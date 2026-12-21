use axum::{Json, extract::State};
use mallard_protocol::activity::Activity;

use super::{ApiError, Caller, Scope, caller::Identity};
use crate::query::App;

pub async fn show(State(app): State<App>, caller: Caller) -> Result<Json<Activity>, ApiError> {
    caller.require(Scope::Read)?;
    if !matches!(caller.identity, Identity::Tailnet { .. }) {
        return Err(ApiError::Forbidden(
            "Only people signed in on the tailnet can see who has been calling Mallard.",
        ));
    }
    Ok(Json(app.history.activity(app.started_at).await?))
}
