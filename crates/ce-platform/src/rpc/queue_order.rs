use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

// Bound the number of locks without tying their lifetime to a session or profile cache.
const LANES: usize = 64;

pub(crate) struct QueueOrder([Mutex<()>; LANES]);

impl Default for QueueOrder {
    fn default() -> Self {
        Self(std::array::from_fn(|_| Mutex::new(())))
    }
}

impl QueueOrder {
    pub(crate) async fn lock(&self, player: Uuid) -> MutexGuard<'_, ()> {
        let lane = (player.as_u128() % LANES as u128) as usize;
        self.0[lane].lock().await
    }
}
