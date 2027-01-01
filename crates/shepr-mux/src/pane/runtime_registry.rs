use std::collections::HashMap;

use super::PaneRuntime;
use shepr_core::layout::PaneId;

/// Server-owned live pane runtimes, keyed by the pane they run.
///
/// A runtime exists only for a live pane: removing a pane removes and shuts
/// down its runtime, and an agent resume replaces the runtime under the same
/// `PaneId`.
///
/// This sits outside `AppState` so pure state can stay focused on workspace,
/// pane, and terminal metadata while the server/application layer owns PTYs,
/// parser backends, detector tasks, and channels.
#[derive(Default)]
pub struct PaneRuntimeRegistry {
    runtimes: HashMap<PaneId, PaneRuntime>,
}

impl PaneRuntimeRegistry {
    pub fn get(&self, pane: &PaneId) -> Option<&PaneRuntime> {
        self.runtimes.get(pane)
    }

    pub fn is_empty(&self) -> bool {
        self.runtimes.is_empty()
    }

    pub fn get_mut(&mut self, pane: &PaneId) -> Option<&mut PaneRuntime> {
        self.runtimes.get_mut(pane)
    }

    /// The launch request supplies this key and the runtime's private event
    /// origin. Keep them together at the call site. A child-IO fixture has
    /// its own unrelated parser ID and is installed under a layout ID.
    /// Replacing a runtime retires its generation even when the key stays.
    pub fn insert(&mut self, pane: PaneId, runtime: PaneRuntime) -> Option<PaneRuntime> {
        self.runtimes.insert(pane, runtime)
    }

    /// A fresh install keeps the existing runtime and drops the incoming
    /// one on collision. Restore allocates fresh IDs for every pane.
    #[must_use]
    pub(crate) fn insert_new(&mut self, pane: PaneId, runtime: PaneRuntime) -> bool {
        let std::collections::hash_map::Entry::Vacant(slot) = self.runtimes.entry(pane) else {
            return false;
        };
        slot.insert(runtime);
        true
    }

    pub fn remove(&mut self, pane: &PaneId) -> Option<PaneRuntime> {
        self.runtimes.remove(pane)
    }

    pub fn clear(&mut self) {
        self.runtimes.clear();
    }

    pub fn latest_presences(&self) -> impl Iterator<Item = (PaneId, super::OwnerObservation)> + '_ {
        self.runtimes
            .iter()
            .filter_map(|(&id, runtime)| Some((id, runtime.owner_watch().latest_presence()?)))
    }

    pub fn values(&self) -> impl Iterator<Item = &PaneRuntime> {
        self.runtimes.values()
    }
}

impl IntoIterator for PaneRuntimeRegistry {
    type Item = (PaneId, PaneRuntime);
    type IntoIter = std::collections::hash_map::IntoIter<PaneId, PaneRuntime>;

    fn into_iter(self) -> Self::IntoIter {
        self.runtimes.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_fresh_install_keeps_the_first_generation() {
        let mut registry = PaneRuntimeRegistry::default();
        let pane = PaneId::alloc();
        let first = PaneRuntime::test_with_screen_bytes(20, 5, b"");
        let generation = first.generation();
        assert!(registry.insert_new(pane, first));
        assert!(!registry.insert_new(pane, PaneRuntime::test_with_screen_bytes(20, 5, b"")));
        let retained = registry.get(&pane).expect("first runtime");
        assert_eq!(retained.generation(), generation);
    }
}
