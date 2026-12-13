//! Server-Sent Events with job progress.

use std::convert::Infallible;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::{Stream, StreamExt};
use tokio_stream::wrappers::BroadcastStream;

use super::AppStateRef;

pub async fn stream(
    State(state): State<AppStateRef>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = BroadcastStream::new(state.events.subscribe()).filter_map(|event| async move {
        // Lagging receivers skip missed events; the frontend reloads on the next one.
        let event = event.ok()?;
        Some(Ok(Event::default().json_data(event).ok()?))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
