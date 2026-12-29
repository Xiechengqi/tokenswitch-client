use rand::Rng;
use std::time::Duration;

pub(super) fn retry_after(result: anyhow::Result<Duration>) -> Duration {
    match result {
        Ok(uptime) if uptime >= Duration::from_secs(10) => {
            Duration::from_secs(rand::thread_rng().gen_range(1..=5))
        }
        Ok(_) => Duration::from_secs(30),
        Err(error) => {
            tracing::debug!(%error, "share edit event listener cycle ended");
            Duration::from_secs(30)
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Event<'a> {
    Pull(&'a str),
    Restarting,
    Ignore,
}

pub(super) fn event(line: &str) -> Event<'_> {
    match line.strip_prefix("event:").map(str::trim) {
        Some(trigger @ ("resync" | "share_edit_available")) => Event::Pull(trigger),
        Some("restarting") => Event::Restarting,
        _ => Event::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{advance, Instant};

    #[tokio::test(start_paused = true)]
    async fn short_connections_back_off_and_stable_streams_reconnect_with_jitter() {
        let connected = Instant::now();
        advance(Duration::from_millis(9_999)).await;
        assert_eq!(
            retry_after(Ok(connected.elapsed())),
            Duration::from_secs(30)
        );
        advance(Duration::from_millis(1)).await;
        for _ in 0..32 {
            assert!((Duration::from_secs(1)..=Duration::from_secs(5))
                .contains(&retry_after(Ok(connected.elapsed()))));
        }
    }

    #[test]
    fn unconfigured_or_failed_listeners_keep_the_long_delay() {
        assert_eq!(retry_after(Ok(Duration::ZERO)), Duration::from_secs(30));
        assert_eq!(
            retry_after(Err(anyhow::anyhow!("incomplete response body"))),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn restart_finishes_the_stream_without_a_pull() {
        assert_eq!(event("event: restarting"), Event::Restarting);
        assert_eq!(event("event:restarting\r"), Event::Restarting);
        assert_eq!(event("data: restarting"), Event::Ignore);
    }
}
