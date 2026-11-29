pub(crate) async fn with_retries<T, E, F, Fut, P>(
    max_retries: u32,
    retry_delay_seconds: f64,
    mut operation: F,
    should_retry: P,
) -> Result<T, E>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
    P: Fn(&T) -> bool,
{
    let mut retries = 0;
    loop {
        let result = operation().await?;
        if retries >= max_retries || !should_retry(&result) {
            return Ok(result);
        }
        retries += 1;
        if retry_delay_seconds > 0.0 {
            tokio::time::sleep(std::time::Duration::from_secs_f64(retry_delay_seconds)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::with_retries;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn attempts_the_initial_call_plus_the_retry_budget() {
        let attempts = AtomicUsize::new(0);
        let result = with_retries(
            2,
            0.0,
            || {
                let attempt = attempts.fetch_add(1, Ordering::Relaxed);
                async move { Ok::<_, &'static str>(attempt) }
            },
            |attempt| *attempt < 2,
        )
        .await
        .unwrap();

        assert_eq!(result, 2);
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn returns_errors_without_retrying() {
        let attempts = AtomicUsize::new(0);
        let result = with_retries(
            2,
            0.0,
            || {
                attempts.fetch_add(1, Ordering::Relaxed);
                async { Err::<usize, _>("runner error") }
            },
            |_| true,
        )
        .await;

        assert_eq!(result, Err("runner error"));
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }
}
