//! Concepts: CSV import, listing, renaming, deleting and concept-wide generation.

use axum::Json;
use axum::extract::{Multipart, Path, State};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{ApiError, ApiResult, AppStateRef};
use crate::db::{self, Concept, Entry, EntryStatus, ImageStatus, Job};
use crate::generation;
use crate::output;
use crate::settings;

#[derive(Serialize, Default, TS)]
#[ts(export)]
pub struct StatusCounts {
    pub total: i64,
    pub pending: i64,
    pub generating: i64,
    pub review: i64,
    pub images_accepted: i64,
    pub model_review: i64,
    pub failed: i64,
    pub accepted: i64,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct ConceptSummary {
    pub concept: Concept,
    pub counts: StatusCounts,
}

async fn counts(state: &AppStateRef, concept_id: i64) -> ApiResult<StatusCounts> {
    let rows: Vec<(EntryStatus, i64)> =
        sqlx::query_as("SELECT status, COUNT(*) FROM entries WHERE concept_id = ? GROUP BY status")
            .bind(concept_id)
            .fetch_all(&state.db)
            .await?;
    let mut counts = StatusCounts::default();
    for (status, n) in rows {
        counts.total += n;
        *match status {
            EntryStatus::Pending => &mut counts.pending,
            EntryStatus::Generating => &mut counts.generating,
            EntryStatus::Review => &mut counts.review,
            EntryStatus::ImagesAccepted => &mut counts.images_accepted,
            EntryStatus::ModelReview => &mut counts.model_review,
            EntryStatus::Failed => &mut counts.failed,
            EntryStatus::Accepted => &mut counts.accepted,
        } += n;
    }
    Ok(counts)
}

pub async fn list(State(state): State<AppStateRef>) -> ApiResult<Json<Vec<ConceptSummary>>> {
    let concepts: Vec<Concept> =
        sqlx::query_as("SELECT * FROM concepts ORDER BY name COLLATE NOCASE, id")
            .fetch_all(&state.db)
            .await?;
    let mut result = Vec::new();
    for concept in concepts {
        let counts = counts(&state, concept.id).await?;
        result.push(ConceptSummary { concept, counts });
    }
    Ok(Json(result))
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct SkippedRow {
    pub line: u64,
    pub reason: String,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct ImportResult {
    pub concept: Concept,
    pub imported: usize,
    pub skipped: Vec<SkippedRow>,
    /// The first iteration of every imported entry is queued right away.
    pub generation: GenerateResult,
}

struct Row {
    title: String,
    description: String,
}

fn parse_csv(bytes: &[u8]) -> Result<(Vec<Row>, Vec<SkippedRow>), ApiError> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|_| ApiError::bad_request("the CSV file must be UTF-8 encoded"))?;
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers = reader
        .headers()
        .map_err(|e| ApiError::bad_request(format!("invalid CSV header: {e}")))?;
    let column = |name: &str| {
        headers
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(name))
    };
    let (Some(title_col), Some(description_col)) = (column("title"), column("description")) else {
        return Err(ApiError::bad_request(
            "the CSV needs a header row with the columns `title` and `description`",
        ));
    };
    let mut rows = Vec::new();
    let mut skipped = Vec::new();
    for record in reader.records() {
        let record = match record {
            Ok(record) => record,
            Err(e) => {
                let line = e.position().map_or(0, |p| p.line());
                skipped.push(SkippedRow {
                    line,
                    reason: format!("invalid CSV: {e}"),
                });
                continue;
            }
        };
        let line = record.position().map_or(0, |p| p.line());
        let title = record.get(title_col).unwrap_or_default().trim().to_string();
        let description = record
            .get(description_col)
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() || description.is_empty() {
            let missing = if title.is_empty() {
                "title"
            } else {
                "description"
            };
            skipped.push(SkippedRow {
                line,
                reason: format!("missing {missing}"),
            });
            continue;
        }
        rows.push(Row { title, description });
    }
    Ok((rows, skipped))
}

/// `POST /api/concepts`, multipart with `file` (CSV) and optional `name`.
pub async fn import(
    State(state): State<AppStateRef>,
    mut multipart: Multipart,
) -> ApiResult<Json<ImportResult>> {
    let mut file: Option<(String, Vec<u8>)> = None;
    let mut name: Option<String> = None;
    while let Some(field) = multipart.next_field().await? {
        match field.name() {
            Some("file") => {
                let filename = field.file_name().unwrap_or("import.csv").to_string();
                file = Some((filename, field.bytes().await?.to_vec()));
            }
            Some("name") => name = Some(field.text().await?),
            _ => {}
        }
    }
    let (source_filename, bytes) =
        file.ok_or_else(|| ApiError::bad_request("no CSV file uploaded"))?;
    let name = name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| {
            source_filename
                .trim_end_matches(".csv")
                .trim_end_matches(".CSV")
                .to_string()
        });

    let (rows, skipped) = parse_csv(&bytes)?;
    if rows.is_empty() {
        return Err(ApiError::bad_request("the CSV contains no valid rows"));
    }

    let settings = settings::load(&state.db).await?;
    let output_dir = settings.output_dir()?;
    settings::validate_output_dir(&output_dir)?;
    let folder_name = output::sanitize(&name);
    let taken: Option<(i64,)> = sqlx::query_as("SELECT id FROM concepts WHERE folder_name = ?")
        .bind(&folder_name)
        .fetch_optional(&state.db)
        .await?;
    let concept_dir = output_dir.join(&folder_name);
    if taken.is_some() || concept_dir.exists() {
        return Err(ApiError::conflict(format!(
            "a concept folder named \"{folder_name}\" already exists; choose another name"
        )));
    }

    let entries: Vec<(i64, &Row, String)> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let number = i as i64 + 1;
            (number, row, output::entry_folder_name(number, &row.title))
        })
        .collect();
    std::fs::create_dir_all(&concept_dir)?;
    for (_, _, folder) in &entries {
        std::fs::create_dir_all(concept_dir.join(folder))?;
    }

    let result = async {
        let now = db::now();
        let mut tx = state.db.begin().await?;
        let concept: Concept = sqlx::query_as(
            "INSERT INTO concepts (name, folder_name, source_filename, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(&name)
        .bind(&folder_name)
        .bind(&source_filename)
        .bind(&now)
        .bind(&now)
        .fetch_one(&mut *tx)
        .await?;
        for (number, row, folder) in &entries {
            sqlx::query(
                "INSERT INTO entries (concept_id, number, title, description, status, folder_name, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(concept.id)
            .bind(number)
            .bind(&row.title)
            .bind(&row.description)
            .bind(EntryStatus::Pending)
            .bind(folder)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok::<_, sqlx::Error>(concept)
    }
    .await;
    match result {
        Ok(concept) => {
            let generation = start_open_entries(&state, concept.id).await?;
            Ok(Json(ImportResult {
                concept,
                imported: entries.len(),
                skipped,
                generation,
            }))
        }
        Err(e) => {
            let _ = output::remove_folder(&concept_dir);
            Err(e.into())
        }
    }
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct EntrySummary {
    pub entry: Entry,
    /// Number of the latest iteration.
    pub iteration: Option<i64>,
    /// Image to show in lists: first selected, otherwise first generated image of the latest iteration.
    pub thumbnail: Option<i64>,
    pub job: Option<Job>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct ConceptDetails {
    pub concept: Concept,
    pub counts: StatusCounts,
    pub entries: Vec<EntrySummary>,
}

pub async fn details(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Json<ConceptDetails>> {
    let concept = db::concept(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    let entries: Vec<Entry> =
        sqlx::query_as("SELECT * FROM entries WHERE concept_id = ? ORDER BY number")
            .bind(id)
            .fetch_all(&state.db)
            .await?;
    let mut summaries = Vec::new();
    for entry in entries {
        let latest = db::latest_iteration(&state.db, entry.id).await?;
        let mut thumbnail = None;
        let mut job = None;
        if let Some(iteration) = &latest {
            let images = db::images_of(&state.db, iteration.id).await?;
            let done = || images.iter().filter(|i| i.status == ImageStatus::Done);
            thumbnail = done()
                .find(|i| i.selected)
                .or_else(|| done().next())
                .map(|i| i.id);
            if entry.status == EntryStatus::Generating {
                job = db::job_of(&state.db, iteration.id).await?;
            }
        }
        summaries.push(EntrySummary {
            entry,
            iteration: latest.map(|i| i.number),
            thumbnail,
            job,
        });
    }
    let counts = counts(&state, id).await?;
    Ok(Json(ConceptDetails {
        concept,
        counts,
        entries: summaries,
    }))
}

async fn any_generating(state: &AppStateRef, concept_id: i64) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM entries e WHERE e.concept_id = ? AND
         (e.status = 'generating' OR EXISTS (
              SELECT 1 FROM iterations i JOIN jobs j ON j.iteration_id = i.id
              WHERE i.entry_id = e.id AND j.idle_model_id IS NOT NULL AND j.status IN ('queued', 'running')
         )))",
    )
    .bind(concept_id)
    .fetch_one(&state.db)
    .await?)
}

#[derive(Deserialize, TS)]
#[ts(export, optional_fields)]
pub struct ConceptUpdate {
    pub name: Option<String>,
    pub folder_name: Option<String>,
}

pub async fn update(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(update): Json<ConceptUpdate>,
) -> ApiResult<Json<Concept>> {
    let concept = db::concept(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    if any_generating(&state, id).await? {
        return Err(ApiError::conflict(
            "the concept cannot be changed while entries are generating",
        ));
    }
    let name = update
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or(concept.name.clone());
    let folder_name = match update.folder_name {
        Some(folder) => {
            let folder = output::sanitize(&folder);
            if folder != concept.folder_name {
                let taken: Option<(i64,)> =
                    sqlx::query_as("SELECT id FROM concepts WHERE folder_name = ?")
                        .bind(&folder)
                        .fetch_optional(&state.db)
                        .await?;
                if taken.is_some() {
                    return Err(ApiError::conflict(format!(
                        "a concept folder named \"{folder}\" already exists"
                    )));
                }
                let settings = settings::load(&state.db).await?;
                output::rename_folder(&settings.output_dir()?, &concept.folder_name, &folder)?;
            }
            folder
        }
        None => concept.folder_name.clone(),
    };
    let concept: Concept = sqlx::query_as(
        "UPDATE concepts SET name = ?, folder_name = ?, updated_at = ? WHERE id = ? RETURNING *",
    )
    .bind(name)
    .bind(folder_name)
    .bind(db::now())
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    // Metadata contains the concept name.
    rewrite_all_metadata(&state, id).await;
    Ok(Json(concept))
}

async fn rewrite_all_metadata(state: &AppStateRef, concept_id: i64) {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT iterations.id FROM iterations JOIN entries ON entries.id = iterations.entry_id WHERE entries.concept_id = ?",
    )
    .bind(concept_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    for id in ids {
        if let Err(e) = generation::write_metadata(state, id).await {
            tracing::warn!("rewriting metadata of iteration {id}: {e:#}");
        }
    }
}

pub async fn delete(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Json<()>> {
    let concept = db::concept(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    if any_generating(&state, id).await? {
        return Err(ApiError::conflict(
            "the concept cannot be deleted while entries are generating",
        ));
    }
    let settings = settings::load(&state.db).await?;
    if let Ok(dir) = settings.output_dir() {
        output::remove_folder(&dir.join(&concept.folder_name))?;
    }
    sqlx::query("DELETE FROM concepts WHERE id = ?")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(()))
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct GenerateResult {
    pub started: usize,
    pub errors: Vec<String>,
}

/// Starts the next iteration for all entries that are pending, in review or failed.
pub async fn generate(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Json<GenerateResult>> {
    db::concept(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    Ok(Json(start_open_entries(&state, id).await?))
}

async fn start_open_entries(state: &AppStateRef, id: i64) -> ApiResult<GenerateResult> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM entries WHERE concept_id = ? AND status IN ('pending', 'review', 'failed') ORDER BY number",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    let mut result = GenerateResult {
        started: 0,
        errors: Vec::new(),
    };
    for entry_id in ids {
        match generation::start(state, entry_id).await {
            Ok(()) => result.started += 1,
            Err(e) => result.errors.push(format!("{e:#}")),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_csv() {
        let csv =
            "\u{feff}Title,description,extra\nA,first,x\n,missing title,\nB,\"multi\nline\",y\n";
        let (rows, skipped) = parse_csv(csv.as_bytes()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].description, "multi\nline");
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].line, 3);
        assert!(parse_csv(b"name,text\na,b\n").is_err());
    }
}
