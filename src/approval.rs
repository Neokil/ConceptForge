//! Finalizing reviews and starting model generation once a concept is approved.

use anyhow::{Context, Result};

use crate::AppState;
use crate::db::{self, Entry, Iteration};
use crate::{generation, output, settings};

pub async fn finalize(
    state: &AppState,
    job_id: i64,
    iteration: &Iteration,
    entry: &Entry,
) -> Result<()> {
    let db = &state.db;
    let concept = db::concept(db, entry.concept_id)
        .await?
        .context("concept not found")?;
    let dir = generation::entry_path(&settings::load(db).await?, &concept, entry)?;
    anyhow::ensure!(
        dir.is_dir(),
        "entry output folder is missing: {}",
        dir.display()
    );
    for image in db::images_of(db, iteration.id)
        .await?
        .into_iter()
        .filter(|image| image.selected)
    {
        let filename = image.filename.context("selected image has no file")?;
        anyhow::ensure!(
            dir.join(&filename).is_file(),
            "selected image is missing: {filename}"
        );
    }

    let input = generation::iteration_input(db, iteration).await?;
    for old in db::iterations_of(db, entry.id).await? {
        let models = db::models_of(db, old.id).await?;
        for image in db::images_of(db, old.id).await? {
            if old.id != iteration.id || !image.selected {
                for model in models.iter().filter(|model| model.image_id == image.id) {
                    for filename in [&model.filename, &model.reference_filename]
                        .into_iter()
                        .flatten()
                    {
                        output::remove_file(&dir.join(filename))?;
                    }
                }
                if let Some(filename) = image.filename {
                    output::remove_file(&dir.join(filename))?;
                }
            }
        }
        if old.id != iteration.id {
            for artifact in crate::character::outputs(db, old.id).await? {
                if let Some(filename) = artifact.filename {
                    output::remove_file(&dir.join(filename))?;
                }
            }
            output::remove_file(&dir.join(output::meta_filename(entry.number, old.number)))?;
        }
    }

    let mut tx = db.begin().await?;
    sqlx::query("UPDATE iterations SET saved_input = ? WHERE id = ?")
        .bind(input.to_string())
        .bind(iteration.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM images WHERE iteration_id = ? AND NOT selected")
        .bind(iteration.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM iterations WHERE entry_id = ? AND id != ?")
        .bind(entry.id)
        .bind(iteration.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    generation::write_metadata(state, iteration.id).await?;

    let mut tx = db.begin().await?;
    let now = db::now();
    sqlx::query("UPDATE jobs SET status = 'done', progress = 1, updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(job_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE entries SET status = CASE WHEN EXISTS (
             SELECT 1 FROM images img WHERE img.iteration_id = ? AND img.selected AND img.status = 'done'
             AND NOT img.models_discarded
             AND NOT EXISTS (SELECT 1 FROM model_revisions m WHERE m.image_id = img.id AND m.approved)
         ) THEN 'images_accepted' ELSE 'accepted' END, updated_at = ? WHERE id = ?",
    )
        .bind(iteration.id)
        .bind(&now)
        .bind(entry.id)
        .execute(&mut *tx)
        .await?;

    // A single-image character goes straight on to modeling and rigging.
    if entry.entry_type == crate::character::EntryType::Character
        && entry.character_model_mode == crate::character::CharacterModelMode::SingleImage
    {
        crate::character::enqueue(
            &mut tx,
            entry.id,
            iteration.id,
            crate::character::NewOutput {
                kind: crate::character::CharacterOutputKind::Rig,
                name: "rig",
                prompt: None,
                mode: Some(entry.character_model_mode),
                rig_id: None,
            },
        )
        .await?;
    }
    let queued = queue_ready_models(&mut tx, Some(concept.id)).await?;
    tx.commit().await?;
    for entry_id in queued {
        state.emit(entry_id).await;
    }
    Ok(())
}

/// Starts the model stage for image-approved concepts, including older imports.
pub async fn queue_ready_models(
    tx: &mut sqlx::SqliteConnection,
    concept_id: Option<i64>,
) -> Result<Vec<i64>> {
    let candidates: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT e.id, i.id FROM entries e JOIN iterations i ON i.entry_id = e.id
         WHERE (?1 IS NULL OR e.concept_id = ?1) AND e.status = 'images_accepted'
           AND e.entry_type = 'object'
           AND NOT EXISTS (SELECT 1 FROM entries other WHERE other.concept_id = e.concept_id
                            AND other.entry_type = 'object'
                           AND other.status NOT IN ('accepted', 'images_accepted', 'model_review')
                           AND NOT (other.status IN ('generating', 'failed') AND COALESCE((
                               SELECT j.step FROM jobs j JOIN iterations it ON it.id = j.iteration_id
                               WHERE it.entry_id = other.id ORDER BY it.number DESC, j.id DESC LIMIT 1
                           ), '') = 'models'))
           AND i.number = (SELECT MAX(number) FROM iterations WHERE entry_id = e.id)
           AND EXISTS (SELECT 1 FROM images img WHERE img.iteration_id = i.id AND img.selected
                        AND img.status = 'done' AND NOT img.models_discarded AND NOT EXISTS (
                           SELECT 1 FROM model_revisions m WHERE m.image_id = img.id AND m.approved))
         ORDER BY e.concept_id, e.number",
    )
    .bind(concept_id).fetch_all(&mut *tx).await?;
    let mut queued = Vec::new();
    for (entry_id, iteration_id) in candidates {
        enqueue_models(tx, entry_id, iteration_id).await?;
        queued.push(entry_id);
    }
    Ok(queued)
}

pub async fn enqueue_models(
    tx: &mut sqlx::SqliteConnection,
    entry_id: i64,
    iteration_id: i64,
) -> Result<()> {
    let now = db::now();
    sqlx::query(
        "INSERT INTO jobs (iteration_id, status, step, created_at, updated_at)
         VALUES (?, 'queued', 'models', ?, ?)",
    )
    .bind(iteration_id)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE entries SET status = 'generating', updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_concepts_with_completed_image_review_queue_models() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO concepts VALUES (1, 'Ready', 'ready', 'a.csv', '', ''),
                                         (2, 'In review', 'review', 'b.csv', '', '');
             INSERT INTO entries (id, concept_id, number, title, description, status, folder_name, overrides, created_at, updated_at)
                  VALUES (1, 1, 1, 'One', '', 'images_accepted', '1', '{}', '', ''),
                         (2, 2, 1, 'Two', '', 'images_accepted', '1', '{}', '', ''),
                         (3, 2, 2, 'Three', '', 'review', '2', '{}', '', ''),
                         (4, 1, 2, 'Traveller', '', 'images_accepted', '2', '{}', '', ''),
                         (5, 1, 3, 'Scout', '', 'pending', '3', '{}', '', '');
             UPDATE entries SET entry_type = 'character' WHERE id IN (4, 5);
             INSERT INTO iterations (id, entry_id, number, title, description, configuration, status, created_at)
                  VALUES (1, 1, 1, 'One', '', '{}', 'review', ''),
                         (2, 2, 1, 'Two', '', '{}', 'review', ''),
                         (3, 3, 1, 'Three', '', '{}', 'review', ''),
                         (4, 4, 1, 'Traveller', '', '{}', 'review', '');
             INSERT INTO images (iteration_id, variant, filename, seed, status, selected, created_at)
                  VALUES (1, 1, 'one.png', 0, 'done', 1, ''),
                         (2, 1, 'two.png', 0, 'done', 1, ''),
                         (4, 1, 'traveller.png', 0, 'done', 1, '');
             INSERT INTO jobs (iteration_id, status, step, created_at, updated_at)
                  VALUES (3, 'done', 'models', '', '');",
        )
        .execute(&db)
        .await
        .unwrap();
        let mut tx = db.begin().await.unwrap();
        assert_eq!(queue_ready_models(&mut tx, None).await.unwrap(), vec![1]);
        assert!(queue_ready_models(&mut tx, None).await.unwrap().is_empty());
        tx.commit().await.unwrap();
        assert_eq!(
            db::entry(&db, 1).await.unwrap().unwrap().status,
            db::EntryStatus::Generating
        );
        assert_eq!(
            db::entry(&db, 2).await.unwrap().unwrap().status,
            db::EntryStatus::ImagesAccepted
        );
    }
}
