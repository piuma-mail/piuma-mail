//! Work done for one account at a time.

use std::sync::Mutex;

/// An account's turn at some work, taken in a list of the accounts doing
/// it. It ends when this is dropped, however the work ends: done, failed,
/// panicked or cancelled at an await. An account is never left marked as
/// busy by work that is no longer there.
pub(super) struct Turn {
    busy: &'static Mutex<Vec<i64>>,
    account: i64,
}

impl Turn {
    /// The turn of `account`, or None while it has one already.
    pub(super) fn take(busy: &'static Mutex<Vec<i64>>, account: i64) -> Option<Self> {
        let mut accounts = busy.lock().unwrap_or_else(|e| e.into_inner());
        if accounts.contains(&account) {
            return None;
        }
        accounts.push(account);
        Some(Turn { busy, account })
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|a| *a != self.account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_has_one_turn_at_a_time() {
        static BUSY: Mutex<Vec<i64>> = Mutex::new(Vec::new());
        let first = Turn::take(&BUSY, 1).unwrap();
        assert!(Turn::take(&BUSY, 1).is_none());
        // Another account doesn't wait for it.
        assert!(Turn::take(&BUSY, 2).is_some());
        drop(first);
        assert!(Turn::take(&BUSY, 1).is_some());
    }

    #[test]
    fn a_turn_ends_with_work_that_panics_or_is_cancelled() {
        static BUSY: Mutex<Vec<i64>> = Mutex::new(Vec::new());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let turn = Turn::take(&BUSY, 1).unwrap();
            let work = tokio::spawn(async move {
                let _turn = turn;
                panic!("the work broke");
            });
            assert!(work.await.unwrap_err().is_panic());
            let turn = Turn::take(&BUSY, 1).expect("free after a panic");

            let work = tokio::spawn(async move {
                let _turn = turn;
                std::future::pending::<()>().await;
            });
            tokio::task::yield_now().await;
            assert!(Turn::take(&BUSY, 1).is_none());
            work.abort();
            assert!(work.await.unwrap_err().is_cancelled());
            assert!(Turn::take(&BUSY, 1).is_some(), "free after a cancel");
        });
    }
}
