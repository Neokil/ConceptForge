//! Queue one extra 3D draft only when there is no regular work.

use anyhow::Result;

use crate::db;

pub async fn enqueue(db: &sqlx::SqlitePool) -> Result<bool> {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let candidate: Option<(i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT img.id, i.id, MAX(m.number) + 1,
                (SELECT r.id FROM model_revisions r WHERE r.image_id = img.id AND r.filename IS NOT NULL
                 ORDER BY r.number DESC LIMIT 1)
         FROM entries e JOIN iterations i ON i.entry_id = e.id
         JOIN images img ON img.iteration_id = i.id JOIN model_revisions m ON m.image_id = img.id
         WHERE e.status = 'model_review' AND img.selected AND img.status = 'done' AND NOT img.models_discarded
           AND i.number = (SELECT MAX(number) FROM iterations WHERE entry_id = e.id)
           AND NOT EXISTS (SELECT 1 FROM jobs WHERE status IN ('queued', 'running'))
         GROUP BY img.id
         HAVING COUNT(*) < 4 AND COUNT(m.filename) > 0 AND MAX(m.approved) = 0
         ORDER BY COUNT(*), e.concept_id, e.number, img.variant
         LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some((image_id, iteration_id, number, based_on)) = candidate else {
        return Ok(false);
    };
    let now = db::now();
    let model_id: i64 = sqlx::query_scalar(
        "INSERT INTO model_revisions (image_id, number, based_on, reference_filename,
                                      reference_prompt, reference_negative_prompt, created_at)
         SELECT ?, ?, id, reference_filename, reference_prompt, reference_negative_prompt, ?
         FROM model_revisions WHERE id = ? RETURNING id",
    )
    .bind(image_id)
    .bind(number)
    .bind(&now)
    .bind(based_on)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO jobs (iteration_id, status, step, created_at, updated_at, idle_model_id)
         VALUES (?, 'queued', 'models', ?, ?, ?)",
    )
    .bind(iteration_id)
    .bind(&now)
    .bind(&now)
    .bind(model_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn idle_variants_rotate_and_stop_at_four() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO concepts VALUES (1, 'Ready', 'ready', 'a.csv', '', '');
             INSERT INTO entries (id, concept_id, number, title, description, status, folder_name, overrides, created_at, updated_at)
                  VALUES (1, 1, 1, 'Asset', '', 'model_review', '1', '{}', '', '');
             INSERT INTO iterations (id, entry_id, number, title, description, configuration, status, created_at)
                  VALUES (1, 1, 1, 'Asset', '', '{}', 'review', '');
             INSERT INTO images (id, iteration_id, variant, filename, seed, status, selected, created_at)
                  VALUES (1, 1, 1, 'a.png', 0, 'done', 1, ''),
                         (2, 1, 2, 'b.png', 0, 'done', 1, ''),
                         (3, 1, 3, 'c.png', 0, 'done', 1, ''),
                         (4, 1, 4, 'd.png', 0, 'done', 1, '');
             UPDATE images SET models_discarded = 1 WHERE id = 4;
             INSERT INTO model_revisions (image_id, number, filename, approved, created_at)
                   VALUES (1, 1, 'a.glb', 0, ''), (2, 1, 'b.glb', 0, ''), (3, 1, 'c.glb', 1, ''), (4, 1, 'd.glb', 0, '');
             INSERT INTO jobs (iteration_id, status, step, created_at, updated_at)
                  VALUES (1, 'queued', 'images', '', '');",
        )
        .execute(&db)
        .await
        .unwrap();
        assert!(!enqueue(&db).await.unwrap());
        sqlx::query("UPDATE jobs SET status = 'done'")
            .execute(&db)
            .await
            .unwrap();
        for number in 2..=4 {
            for image_id in 1..=2 {
                assert!(enqueue(&db).await.unwrap());
                assert!(!enqueue(&db).await.unwrap());
                let queued: (i64, i64, i64) = sqlx::query_as(
                    "SELECT m.id, m.image_id, m.number FROM jobs j JOIN model_revisions m
                     ON m.id = j.idle_model_id WHERE j.status = 'queued'",
                )
                .fetch_one(&db)
                .await
                .unwrap();
                assert_eq!((queued.1, queued.2), (image_id, number));
                sqlx::query("UPDATE model_revisions SET filename = 'draft.glb' WHERE id = ?")
                    .bind(queued.0)
                    .execute(&db)
                    .await
                    .unwrap();
                sqlx::query("UPDATE jobs SET status = 'done' WHERE idle_model_id = ?")
                    .bind(queued.0)
                    .execute(&db)
                    .await
                    .unwrap();
            }
        }
        assert!(!enqueue(&db).await.unwrap());
    }
}
