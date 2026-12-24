use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};

use crate::{hex, random};

/// Enough for a crowd, and little enough to keep in memory.
const MAX: usize = 10_000;

/// Things to remember for a while, by a secret name.
pub struct Expiring<T> {
    lifetime: Duration,
    items: HashMap<String, (Instant, T)>,
}

impl<T: Clone> Expiring<T> {
    pub fn get(&self, name: &str) -> Option<T> {
        let (added, item) = self.items.get(name)?;
        (added.elapsed() < self.lifetime).then(|| item.clone())
    }
}

impl<T> Expiring<T> {
    pub fn new(lifetime: Duration) -> Self {
        let items = HashMap::new();
        Self { lifetime, items }
    }

    pub fn insert(&mut self, item: T) -> Result<String> {
        let lifetime = self.lifetime;
        self.items
            .retain(|_, (added, _)| added.elapsed() < lifetime);
        ensure!(self.items.len() < MAX, "too much going on");
        let name = hex(&random()?);
        self.items.insert(name.clone(), (Instant::now(), item));
        Ok(name)
    }

    pub fn take(&mut self, name: &str) -> Option<T> {
        let (added, item) = self.items.remove(name)?;
        (added.elapsed() < self.lifetime).then_some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn things_are_taken_once_and_expire() {
        let mut lasting = Expiring::new(Duration::from_secs(60));
        let name = lasting.insert(1).unwrap();
        assert_eq!(lasting.get(&name), Some(1));
        assert_eq!(lasting.take(&name), Some(1));
        assert_eq!(lasting.take(&name), None);
        let mut brief = Expiring::new(Duration::ZERO);
        let name = brief.insert(1).unwrap();
        assert_eq!(brief.get(&name), None);
        assert_eq!(brief.take(&name), None);
    }
}
