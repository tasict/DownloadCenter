//! The public tracker list.

use std::sync::Arc;

use dcd_api::{Answer, Api, Call, Error, routes};
use dcd_auth::{Admin, Principal};
use dcd_trackers::Trackers;

pub fn serve(api: &mut Api, trackers: &Trackers) {
    let trackers = Arc::new(trackers.clone());
    api.serve(routes::PUBLIC_TRACKERS, &trackers, list);
    api.serve(routes::REFRESH_TRACKERS, &trackers, refresh);
}

async fn list(trackers: &Trackers, _: &Principal, _: &mut Call) -> Result<Answer, Error> {
    Ok(Answer::json(&trackers.info()))
}

/// A failure keeps the list, and the answer says why.
async fn refresh(trackers: &Trackers, _: Admin<'_>, _: &mut Call) -> Result<Answer, Error> {
    Ok(Answer::json(&trackers.refresh().await))
}
