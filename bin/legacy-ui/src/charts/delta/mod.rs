mod render;

use crate::{
    charts::BidAskDeltaData,
    market::{ChartDataRequest, ChartSnapshot},
};

pub(super) const TITLE: &str = "DELTA · ASK − BID POR BAR";
pub(super) const MENU_LABEL: &str = "Delta Bid/Ask";

pub(super) use render::show;

pub(super) fn calculate_indicators(snapshot: &ChartSnapshot) -> BidAskDeltaData {
    super::bid_ask_flow::calculate_delta_indicators(snapshot)
}

pub(super) fn data_request(history_limit: u64) -> ChartDataRequest {
    super::bid_ask_flow::data_request(history_limit)
}
