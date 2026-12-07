use prost::Message;

pub(super) const RESPONSE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Message)]
pub(super) struct StatusResponse {
    #[prost(message, optional, tag = "1")]
    pub user_status: Option<DevinUserStatus>,
}

#[derive(Message)]
pub struct DevinUserStatus {
    #[prost(string, optional, tag = "3")]
    pub user_name: Option<String>,
    #[prost(string, optional, tag = "5")]
    pub team_id: Option<String>,
    #[prost(string, optional, tag = "7")]
    pub email: Option<String>,
    #[prost(message, optional, tag = "13")]
    pub plan_status: Option<DevinPlanStatus>,
    #[prost(string, optional, tag = "36")]
    pub user_id: Option<String>,
}

#[derive(Message)]
pub struct DevinPlanStatus {
    #[prost(message, optional, tag = "1")]
    pub plan: Option<DevinPlan>,
    #[prost(uint64, optional, tag = "14")]
    pub daily_remaining_percent: Option<u64>,
    #[prost(uint64, optional, tag = "15")]
    pub weekly_remaining_percent: Option<u64>,
    #[prost(int64, optional, tag = "17")]
    pub daily_reset_unix: Option<i64>,
    #[prost(int64, optional, tag = "18")]
    pub weekly_reset_unix: Option<i64>,
}

#[derive(Message)]
pub struct DevinPlan {
    #[prost(string, optional, tag = "2")]
    pub name: Option<String>,
}

pub(super) fn decode_response(body: &[u8]) -> Result<DevinUserStatus, super::DevinAuthError> {
    let status = StatusResponse::decode(body)
        .map_err(|_| super::DevinAuthError::InvalidResponse)?
        .user_status
        .ok_or(super::DevinAuthError::InvalidResponse)?;
    if let Some(plan) = &status.plan_status {
        if [plan.daily_remaining_percent, plan.weekly_remaining_percent]
            .into_iter()
            .flatten()
            .any(|percent| percent > 100)
        {
            return Err(super::DevinAuthError::InvalidResponse);
        }
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_observation_distinguishes_absence_and_zero() {
        // status(1) → plan_status(13) → daily_remaining_percent(14): 0
        let status = decode_response(&[0x0a, 0x04, 0x6a, 0x02, 0x70, 0x00]).unwrap();
        let plan = status.plan_status.unwrap();
        assert_eq!(plan.daily_remaining_percent, Some(0));
        assert_eq!(plan.weekly_remaining_percent, None);
        assert!(decode_response(&[0x0a, 0x04, 0x6a, 0x02, 0x70, 0x65]).is_err());
        assert!(decode_response(&[0x0a, 0x04, 0x6a]).is_err());
    }
}
