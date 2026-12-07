//! Bounded receive-only state. No caller recv future owns a partial datagram.
use super::*;

#[derive(Clone, Default)]
pub(super) struct SnapshotAssembly {
    revision: u64,
    count: u8,
    started: Option<Instant>,
    pages: [Option<Vec<RelayPeer>>; 2],
}
impl SnapshotAssembly {
    pub(super) fn expire(&mut self, now: Instant) {
        if self
            .started
            .is_some_and(|start| now.duration_since(start) >= Duration::from_secs(2))
        {
            *self = Self::default();
        }
    }
    pub(super) fn ingest(
        &mut self,
        revision: u64,
        index: u8,
        count: u8,
        peers: Vec<RelayPeer>,
        now: Instant,
    ) -> Result<Option<Vec<RelayPeer>>, ()> {
        if revision == 0
            || !(1..=2).contains(&count)
            || index >= count
            || peers.is_empty()
            || peers.len() > 32
            || (index + 1 < count && peers.len() != 32)
            || !peers.windows(2).all(|p| p[0].client_id < p[1].client_id)
            || peers.iter().any(|p| !virtual_ip(p.virtual_ip))
        {
            return Err(());
        }
        self.expire(now);
        if revision < self.revision {
            return Err(());
        }
        if revision > self.revision {
            *self = Self {
                revision,
                count,
                started: Some(now),
                pages: Default::default(),
            };
        }
        if count != self.count {
            return Err(());
        }
        if self.pages[index as usize]
            .as_ref()
            .is_some_and(|old| *old != peers)
        {
            return Err(());
        }
        // Cross-page uniqueness is checked before replay admission by caller.
        for page in self.pages.iter().flatten() {
            if page.iter().any(|old| {
                peers
                    .iter()
                    .any(|new| old.client_id == new.client_id || old.virtual_ip == new.virtual_ip)
            }) && self.pages[index as usize].as_ref() != Some(page)
            {
                return Err(());
            }
        }
        self.pages[index as usize] = Some(peers);
        if self.pages[..count as usize].iter().any(Option::is_none) {
            return Ok(None);
        }
        let complete: Vec<_> = self.pages[..count as usize]
            .iter()
            .flatten()
            .flatten()
            .copied()
            .collect();
        if !complete.windows(2).all(|p| p[0].client_id < p[1].client_id)
            || complete
                .iter()
                .enumerate()
                .any(|(i, p)| complete[..i].iter().any(|q| q.virtual_ip == p.virtual_ip))
        {
            return Err(());
        }
        Ok(Some(complete))
    }
}

type PartialKey = (SocketAddrV4, u16, u64);
struct Partial {
    created: Instant,
    count: u8,
    length: u16,
    fragments: [Option<Vec<u8>>; 2],
}
#[derive(Default)]
pub(super) struct Reassembly {
    partials: BTreeMap<PartialKey, Partial>,
    completed: BTreeMap<(Ipv4Addr, u16), VecDeque<u64>>,
}
impl Reassembly {
    pub(super) fn expire(&mut self, now: Instant) {
        self.partials
            .retain(|_, p| now.duration_since(p.created) < Duration::from_millis(250));
    }
    pub(super) fn retain_sources(&mut self, peers: &BTreeMap<Ipv4Addr, RelayPeer>) {
        self.partials
            .retain(|(source, _, _), _| peers.contains_key(source.ip()));
        self.completed.retain(|(ip, _), _| peers.contains_key(ip));
    }
    pub(super) fn valid(&self, data: &RelayData<'_>, now: Instant) -> bool {
        if self
            .completed
            .get(&(*data.source.ip(), data.source.port()))
            .is_some_and(|ids| ids.contains(&data.datagram_id))
        {
            return false;
        }
        let key = (data.source, data.target.port(), data.datagram_id);
        if let Some(partial) = self
            .partials
            .get(&key)
            .filter(|p| now.duration_since(p.created) < Duration::from_millis(250))
        {
            if partial.count != data.fragment_count || partial.length != data.total_len {
                return false;
            }
            if partial.fragments[data.fragment_index as usize]
                .as_ref()
                .is_some_and(|old| old.as_slice() != data.payload)
            {
                return false;
            }
        }
        true
    }
    pub(super) fn ingest(&mut self, data: &RelayData<'_>, now: Instant) -> Option<Vec<u8>> {
        self.expire(now);
        let key = (data.source, data.target.port(), data.datagram_id);
        if !self.partials.contains_key(&key) && self.partials.len() >= 32 {
            let oldest = self
                .partials
                .iter()
                .min_by_key(|(_, p)| p.created)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                self.partials.remove(&oldest);
            }
        }
        let partial = self.partials.entry(key).or_insert_with(|| Partial {
            created: now,
            count: data.fragment_count,
            length: data.total_len,
            fragments: Default::default(),
        });
        partial.fragments[data.fragment_index as usize]
            .get_or_insert_with(|| data.payload.to_vec());
        if partial.fragments[..partial.count as usize]
            .iter()
            .any(Option::is_none)
        {
            return None;
        }
        let partial = self.partials.remove(&key)?;
        let mut bytes = Vec::with_capacity(usize::from(partial.length));
        for fragment in partial
            .fragments
            .into_iter()
            .take(partial.count as usize)
            .flatten()
        {
            bytes.extend(fragment);
        }
        let completed = self
            .completed
            .entry((*data.source.ip(), data.source.port()))
            .or_default();
        completed.push_back(data.datagram_id);
        if completed.len() > 256 {
            completed.pop_front();
        }
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn peer(id: u8) -> RelayPeer {
        RelayPeer {
            client_id: [id; 16],
            virtual_ip: Ipv4Addr::new(100, 64, 0, id),
        }
    }
    #[test]
    fn snapshots_are_atomic_ordered_unique_and_expire_without_extending_on_duplicates() {
        let mut assembly = SnapshotAssembly::default();
        let now = Instant::now();
        let first: Vec<_> = (1..=32).map(peer).collect();
        assert!(assembly
            .ingest(1, 1, 2, vec![peer(33)], now)
            .unwrap()
            .is_none());
        assert!(assembly
            .ingest(1, 0, 2, first.clone(), now)
            .unwrap()
            .is_some());
        assert!(assembly
            .ingest(2, 1, 2, vec![peer(1)], now)
            .unwrap()
            .is_none());
        assert!(assembly.ingest(2, 0, 2, first.clone(), now).is_err());
        let mut assembly = SnapshotAssembly::default();
        assert!(assembly
            .ingest(3, 0, 2, first.clone(), now)
            .unwrap()
            .is_none());
        assert!(assembly
            .ingest(3, 0, 2, first.clone(), now + Duration::from_secs(1))
            .unwrap()
            .is_none());
        assert!(assembly
            .ingest(3, 1, 2, vec![peer(33)], now + Duration::from_secs(2))
            .unwrap()
            .is_none());
        assert!(assembly
            .ingest(3, 0, 2, first, now + Duration::from_secs(2))
            .unwrap()
            .is_some());
    }
    #[test]
    fn reassembly_handles_reverse_order_conflicts_ttl_capacity_and_completed_replay() {
        let now = Instant::now();
        let mut state = Reassembly::default();
        let bytes = [42; 1200];
        let mut fragment = RelayData {
            source: SocketAddrV4::new(peer(1).virtual_ip, 19443),
            target: SocketAddrV4::new(peer(2).virtual_ip, 19444),
            datagram_id: 1,
            fragment_index: 1,
            fragment_count: 2,
            total_len: 1200,
            payload: &bytes[1088..],
        };
        assert!(state.valid(&fragment, now));
        assert!(state.ingest(&fragment, now).is_none());
        fragment.payload = &[7; 112];
        assert!(!state.valid(&fragment, now));
        fragment.payload = &bytes[..1088];
        fragment.fragment_index = 0;
        assert_eq!(state.ingest(&fragment, now).unwrap(), bytes);
        assert!(!state.valid(&fragment, now));
        for id in 2..=34 {
            fragment.datagram_id = id;
            assert!(state.ingest(&fragment, now).is_none());
        }
        assert_eq!(state.partials.len(), 32);
        state.expire(now + Duration::from_millis(250));
        assert!(state.partials.is_empty());
        state.retain_sources(&BTreeMap::new());
        assert!(state.completed.is_empty());
    }
}
