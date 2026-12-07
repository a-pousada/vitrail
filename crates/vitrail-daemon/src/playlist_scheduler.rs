use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vitrail_proto::{
    OutputAssignment, OutputPlaylist, OutputPlaylistStatus, OutputTarget, PlaylistConfig,
    PlaylistOrder, PlaylistRuntimeStatus, PlaylistTrigger, WallpaperSpec,
};

#[derive(Debug, Clone)]
struct OutputPlaylistState {
    current_index: usize,
    shuffle_order: Vec<usize>,
    shuffle_pos: usize,
    history: Vec<usize>,
    last_change: Instant,
    login_applied: bool,
    last_time_slot: Option<(u8, u8)>,
    item_count: usize,
    order: PlaylistOrder,
}

impl OutputPlaylistState {
    fn new(len: usize, order: PlaylistOrder, now: Instant, seed: u64) -> Self {
        let shuffle_order = build_shuffle_order(len, seed);
        let initial_index = if len == 0 {
            0
        } else if order == PlaylistOrder::Shuffle {
            shuffle_order[0]
        } else {
            0
        };
        Self {
            current_index: initial_index,
            shuffle_order,
            shuffle_pos: 0,
            history: Vec::new(),
            last_change: now,
            login_applied: false,
            last_time_slot: None,
            item_count: len,
            order,
        }
    }

    fn reconcile(&mut self, len: usize, order: PlaylistOrder, seed: u64) {
        if self.item_count != len || self.order != order {
            self.item_count = len;
            self.order = order;
            self.shuffle_order = build_shuffle_order(len, seed);
            self.shuffle_pos = 0;
            self.history.clear();
            if len == 0 {
                self.current_index = 0;
            } else if self.current_index >= len {
                self.current_index = if order == PlaylistOrder::Shuffle {
                    self.shuffle_order[0]
                } else {
                    0
                };
            }
        }
    }

    fn step_forward(&mut self, seed: u64) -> Option<usize> {
        if self.item_count == 0 {
            return None;
        }
        self.history.push(self.current_index);
        if self.history.len() > 64 {
            self.history.remove(0);
        }
        match self.order {
            PlaylistOrder::Sequential => {
                self.current_index = (self.current_index + 1) % self.item_count;
            }
            PlaylistOrder::Shuffle => {
                if self.shuffle_order.len() != self.item_count {
                    self.shuffle_order = build_shuffle_order(self.item_count, seed);
                    self.shuffle_pos = 0;
                }
                self.shuffle_pos += 1;
                if self.shuffle_pos >= self.shuffle_order.len() {
                    self.shuffle_order = build_shuffle_order(self.item_count, seed ^ 0x9E37_79B9);
                    if self.shuffle_order.len() > 1 && self.shuffle_order[0] == self.current_index {
                        self.shuffle_order.swap(0, 1);
                    }
                    self.shuffle_pos = 0;
                }
                self.current_index = self.shuffle_order[self.shuffle_pos];
            }
        }
        Some(self.current_index)
    }

    fn step_backward(&mut self) -> Option<usize> {
        if self.item_count == 0 {
            return None;
        }
        if let Some(prev) = self.history.pop() {
            self.current_index = prev.min(self.item_count - 1);
            return Some(self.current_index);
        }
        match self.order {
            PlaylistOrder::Sequential => {
                self.current_index = if self.current_index == 0 {
                    self.item_count - 1
                } else {
                    self.current_index - 1
                };
            }
            PlaylistOrder::Shuffle => {
                if !self.shuffle_order.is_empty() {
                    self.shuffle_pos = if self.shuffle_pos == 0 {
                        self.shuffle_order.len() - 1
                    } else {
                        self.shuffle_pos - 1
                    };
                    self.current_index = self.shuffle_order[self.shuffle_pos];
                }
            }
        }
        Some(self.current_index)
    }
}

pub struct PlaylistScheduler {
    outputs: HashMap<String, OutputPlaylistState>,
    last_group_change: HashMap<String, Instant>,
    rng_counter: u64,
}

impl Default for PlaylistScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaylistScheduler {
    pub fn new() -> Self {
        Self {
            outputs: HashMap::new(),
            last_group_change: HashMap::new(),
            rng_counter: 1,
        }
    }

    fn next_seed(&mut self, output: &str) -> u64 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x517c_c1b7_2722_0a95);
        let mut h = nanos ^ self.rng_counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for b in output.as_bytes() {
            h = h.rotate_left(5) ^ u64::from(*b);
        }
        self.rng_counter = self.rng_counter.wrapping_add(1);
        h.max(1)
    }

    pub fn sync_with_config(
        &mut self,
        cfg: &PlaylistConfig,
        now: Instant,
    ) -> Vec<(String, OutputAssignment)> {
        self.outputs.retain(|k, _| cfg.per_output.contains_key(k));
        let mut updates = Vec::new();

        for (output, pl) in &cfg.per_output {
            let seed = self.next_seed(output);
            let is_new = !self.outputs.contains_key(output);
            let state = self
                .outputs
                .entry(output.clone())
                .or_insert_with(|| OutputPlaylistState::new(pl.items.len(), pl.order, now, seed));
            state.reconcile(pl.items.len(), pl.order, seed);

            if let Some(group) = &pl.sync_group {
                self.last_group_change.entry(group.clone()).or_insert(now);
            }

            if pl.enabled
                && !pl.paused
                && !pl.items.is_empty()
                && (is_new
                    || (matches!(pl.trigger, PlaylistTrigger::OnLogin) && !state.login_applied))
            {
                state.login_applied = true;
                state.last_change = now;
                let idx = state.current_index.min(pl.items.len() - 1);
                updates.push((output.clone(), effective_assignment(pl, idx)));
            }
        }

        updates
    }

    pub fn tick(
        &mut self,
        cfg: &PlaylistConfig,
        now: Instant,
        global_paused: bool,
    ) -> Vec<(String, OutputAssignment)> {
        let hm = current_utc_hm();
        self.tick_with_hm(cfg, now, global_paused, hm)
    }

    pub fn tick_with_hm(
        &mut self,
        cfg: &PlaylistConfig,
        now: Instant,
        global_paused: bool,
        current_hm: (u8, u8),
    ) -> Vec<(String, OutputAssignment)> {
        if global_paused {
            return Vec::new();
        }

        let mut updates = Vec::new();
        let mut due_groups: Vec<String> = Vec::new();

        // 1. Check synchronized groups first so all members advance on the exact same tick.
        let mut group_names: Vec<String> = cfg
            .per_output
            .values()
            .filter(|pl| pl.enabled && !pl.paused && !pl.items.is_empty())
            .filter_map(|pl| pl.sync_group.clone())
            .collect();
        group_names.sort();
        group_names.dedup();

        for group in group_names {
            let interval_secs = cfg
                .per_output
                .values()
                .filter(|pl| {
                    pl.enabled
                        && !pl.paused
                        && !pl.items.is_empty()
                        && pl.sync_group.as_deref() == Some(group.as_str())
                })
                .filter_map(|pl| match pl.trigger {
                    PlaylistTrigger::Timer { interval_secs } => Some(interval_secs),
                    _ => None,
                })
                .min()
                .unwrap_or(cfg.sync_interval_secs)
                .max(10);

            let last = *self.last_group_change.entry(group.clone()).or_insert(now);
            if now.duration_since(last) >= Duration::from_secs(interval_secs) {
                due_groups.push(group);
            }
        }

        for group in &due_groups {
            self.last_group_change.insert(group.clone(), now);
        }

        // 2. Advance outputs belonging to due sync groups, or independent Timer / TimeOfDay outputs.
        let output_names: Vec<String> = cfg.per_output.keys().cloned().collect();
        for output in output_names {
            let Some(pl) = cfg.per_output.get(&output) else {
                continue;
            };
            if !pl.enabled || pl.paused || pl.items.is_empty() {
                continue;
            }
            let seed = self.next_seed(&output);
            let Some(state) = self.outputs.get_mut(&output) else {
                continue;
            };
            state.reconcile(pl.items.len(), pl.order, seed);

            if let Some(group) = &pl.sync_group {
                if due_groups.contains(group)
                    && let Some(idx) = state.step_forward(seed)
                {
                    state.last_change = now;
                    updates.push((output, effective_assignment(pl, idx)));
                }
                continue;
            }

            match &pl.trigger {
                PlaylistTrigger::Timer { interval_secs } => {
                    let secs = (*interval_secs).max(10);
                    if now.duration_since(state.last_change) >= Duration::from_secs(secs)
                        && let Some(idx) = state.step_forward(seed)
                    {
                        state.last_change = now;
                        updates.push((output, effective_assignment(pl, idx)));
                    }
                }
                PlaylistTrigger::OnLogin => {}
                PlaylistTrigger::TimeOfDay { slots } => {
                    if state.last_time_slot != Some(current_hm)
                        && let Some(slot) = slots
                            .iter()
                            .find(|s| s.hour == current_hm.0 && s.minute == current_hm.1)
                    {
                        state.last_time_slot = Some(current_hm);
                        let idx = slot.entry_index % pl.items.len();
                        state.current_index = idx;
                        state.last_change = now;
                        updates.push((output, effective_assignment(pl, idx)));
                    }
                }
            }
        }

        updates
    }

    pub fn advance(
        &mut self,
        cfg: &PlaylistConfig,
        target: &OutputTarget,
        step_forward: bool,
        now: Instant,
    ) -> Vec<(String, OutputAssignment)> {
        let mut updates = Vec::new();
        let output_names: Vec<String> = cfg.per_output.keys().cloned().collect();

        for output in output_names {
            let matches = match target {
                OutputTarget::All => true,
                OutputTarget::Output(name) => name == &output,
            };
            if !matches {
                continue;
            }
            let Some(pl) = cfg.per_output.get(&output) else {
                continue;
            };
            if !pl.enabled || pl.items.is_empty() {
                continue;
            }
            let seed = self.next_seed(&output);
            let state = self
                .outputs
                .entry(output.clone())
                .or_insert_with(|| OutputPlaylistState::new(pl.items.len(), pl.order, now, seed));
            state.reconcile(pl.items.len(), pl.order, seed);

            let next_idx = if step_forward {
                state.step_forward(seed)
            } else {
                state.step_backward()
            };
            if let Some(idx) = next_idx {
                state.last_change = now;
                if matches!(target, OutputTarget::All)
                    && let Some(group) = &pl.sync_group
                {
                    self.last_group_change.insert(group.clone(), now);
                }
                updates.push((output, effective_assignment(pl, idx)));
            }
        }

        updates
    }

    pub fn build_runtime_status(
        &self,
        cfg: &PlaylistConfig,
        now: Instant,
    ) -> PlaylistRuntimeStatus {
        let mut outputs = Vec::with_capacity(cfg.per_output.len());
        for (output, pl) in &cfg.per_output {
            let state = self.outputs.get(output);
            let current_index = state
                .map(|s| {
                    if pl.items.is_empty() {
                        0
                    } else {
                        s.current_index.min(pl.items.len() - 1)
                    }
                })
                .unwrap_or(0);
            let current_title = pl.items.get(current_index).map(|i| i.title.clone());

            let next_change_in_secs = if !pl.enabled || pl.paused || pl.items.is_empty() {
                None
            } else if let Some(group) = &pl.sync_group {
                let interval = match pl.trigger {
                    PlaylistTrigger::Timer { interval_secs } => interval_secs.max(10),
                    _ => cfg.sync_interval_secs.max(10),
                };
                let last = self.last_group_change.get(group).copied().unwrap_or(now);
                let elapsed = now.duration_since(last).as_secs();
                Some(interval.saturating_sub(elapsed))
            } else {
                match pl.trigger {
                    PlaylistTrigger::Timer { interval_secs } => {
                        let interval = interval_secs.max(10);
                        let last = state.map(|s| s.last_change).unwrap_or(now);
                        let elapsed = now.duration_since(last).as_secs();
                        Some(interval.saturating_sub(elapsed))
                    }
                    PlaylistTrigger::OnLogin | PlaylistTrigger::TimeOfDay { .. } => None,
                }
            };

            outputs.push(OutputPlaylistStatus {
                output: output.clone(),
                name: pl.name.clone(),
                enabled: pl.enabled,
                paused: pl.paused,
                order: pl.order,
                sync_group: pl.sync_group.clone(),
                current_index,
                total_items: pl.items.len(),
                current_title,
                next_change_in_secs,
            });
        }
        PlaylistRuntimeStatus { outputs }
    }
}

fn effective_assignment(pl: &OutputPlaylist, idx: usize) -> OutputAssignment {
    let mut assignment = pl.items[idx].assignment.clone();
    if let Some(fit_override) = pl.fit_override {
        match &mut assignment.wallpaper {
            WallpaperSpec::Video { fit, .. } | WallpaperSpec::Scene { fit, .. } => {
                *fit = fit_override;
            }
            WallpaperSpec::Procedural { .. } | WallpaperSpec::Web { .. } => {}
        }
    }
    assignment.sanitized()
}

fn build_shuffle_order(len: usize, mut seed: u64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    if len <= 1 {
        return order;
    }
    seed = seed.max(1);
    for i in (1..len).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed as usize) % (i + 1);
        order.swap(i, j);
    }
    order
}

fn current_utc_hm() -> (u8, u8) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let day_secs = secs % 86_400;
    let hour = (day_secs / 3600) as u8;
    let minute = ((day_secs % 3600) / 60) as u8;
    (hour, minute)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashSet};
    use vitrail_proto::{PlaylistItem, ProceduralPreset};

    fn make_item(id: &str, preset: ProceduralPreset) -> PlaylistItem {
        PlaylistItem {
            id: id.to_string(),
            title: id.to_string(),
            assignment: OutputAssignment {
                wallpaper: WallpaperSpec::Procedural {
                    preset,
                    speed: 1.0,
                    parallax: true,
                    intensity: 1.0,
                    primary_color: [0.1, 0.2, 0.3],
                    accent_color: [0.4, 0.5, 0.6],
                },
                ..Default::default()
            },
        }
    }

    #[test]
    fn sequential_wraps_around_and_prev_restores() {
        let mut cfg = PlaylistConfig::default();
        cfg.per_output.insert(
            "DP-2".to_string(),
            OutputPlaylist {
                name: "UW".to_string(),
                enabled: true,
                paused: false,
                order: PlaylistOrder::Sequential,
                trigger: PlaylistTrigger::Timer { interval_secs: 60 },
                sync_group: None,
                fit_override: None,
                rule: None,
                items: vec![
                    make_item("a", ProceduralPreset::StainedGlass),
                    make_item("b", ProceduralPreset::FluidAurora),
                ],
            },
        );

        let t0 = Instant::now();
        let mut sched = PlaylistScheduler::new();
        let init = sched.sync_with_config(&cfg, t0);
        assert_eq!(init.len(), 1);

        let u1 = sched.tick_with_hm(&cfg, t0 + Duration::from_secs(60), false, (12, 0));
        assert_eq!(u1.len(), 1);
        assert_eq!(
            sched
                .build_runtime_status(&cfg, t0 + Duration::from_secs(60))
                .outputs[0]
                .current_index,
            1
        );

        let u2 = sched.tick_with_hm(&cfg, t0 + Duration::from_secs(120), false, (12, 1));
        assert_eq!(u2.len(), 1);
        assert_eq!(
            sched
                .build_runtime_status(&cfg, t0 + Duration::from_secs(120))
                .outputs[0]
                .current_index,
            0
        );

        let prev = sched.advance(
            &cfg,
            &OutputTarget::Output("DP-2".to_string()),
            false,
            t0 + Duration::from_secs(125),
        );
        assert_eq!(prev.len(), 1);
        assert_eq!(
            sched
                .build_runtime_status(&cfg, t0 + Duration::from_secs(125))
                .outputs[0]
                .current_index,
            1
        );
    }

    #[test]
    fn shuffle_visits_all_without_repeats() {
        let mut cfg = PlaylistConfig::default();
        cfg.per_output.insert(
            "DP-1".to_string(),
            OutputPlaylist {
                name: "Portrait".to_string(),
                enabled: true,
                paused: false,
                order: PlaylistOrder::Shuffle,
                trigger: PlaylistTrigger::Timer { interval_secs: 10 },
                sync_group: None,
                fit_override: None,
                rule: None,
                items: vec![
                    make_item("1", ProceduralPreset::StainedGlass),
                    make_item("2", ProceduralPreset::FluidAurora),
                    make_item("3", ProceduralPreset::MinimalGradient),
                    make_item("4", ProceduralPreset::FluidAurora),
                ],
            },
        );

        let t0 = Instant::now();
        let mut sched = PlaylistScheduler::new();
        sched.sync_with_config(&cfg, t0);
        let mut visited = HashSet::new();
        visited.insert(sched.build_runtime_status(&cfg, t0).outputs[0].current_index);
        for step in 1..4 {
            let now = t0 + Duration::from_secs(step * 10);
            sched.tick_with_hm(&cfg, now, false, (12, 0));
            visited.insert(sched.build_runtime_status(&cfg, now).outputs[0].current_index);
        }
        assert_eq!(visited.len(), 4);
    }

    #[test]
    fn sync_group_advances_dp2_and_dp1_together_on_same_tick() {
        let mut per_output = BTreeMap::new();
        per_output.insert(
            "DP-2".to_string(),
            OutputPlaylist {
                name: "Ultrawide".to_string(),
                enabled: true,
                paused: false,
                order: PlaylistOrder::Sequential,
                trigger: PlaylistTrigger::Timer { interval_secs: 30 },
                sync_group: Some("default".to_string()),
                fit_override: None,
                rule: None,
                items: vec![
                    make_item("uw1", ProceduralPreset::StainedGlass),
                    make_item("uw2", ProceduralPreset::FluidAurora),
                ],
            },
        );
        per_output.insert(
            "DP-1".to_string(),
            OutputPlaylist {
                name: "Portrait".to_string(),
                enabled: true,
                paused: false,
                order: PlaylistOrder::Sequential,
                trigger: PlaylistTrigger::Timer { interval_secs: 30 },
                sync_group: Some("default".to_string()),
                fit_override: None,
                rule: None,
                items: vec![
                    make_item("p1", ProceduralPreset::MinimalGradient),
                    make_item("p2", ProceduralPreset::FluidAurora),
                ],
            },
        );
        let cfg = PlaylistConfig {
            sync_interval_secs: 30,
            per_output,
        };

        let t0 = Instant::now();
        let mut sched = PlaylistScheduler::new();
        sched.sync_with_config(&cfg, t0);

        let before = sched.tick_with_hm(&cfg, t0 + Duration::from_secs(29), false, (12, 0));
        assert!(before.is_empty());

        let on_tick = sched.tick_with_hm(&cfg, t0 + Duration::from_secs(30), false, (12, 0));
        assert_eq!(on_tick.len(), 2);
        let st = sched.build_runtime_status(&cfg, t0 + Duration::from_secs(30));
        assert_eq!(st.outputs[0].current_index, 1);
        assert_eq!(st.outputs[1].current_index, 1);
    }

    #[test]
    fn paused_playlist_does_not_advance() {
        let mut cfg = PlaylistConfig::default();
        cfg.per_output.insert(
            "DP-2".to_string(),
            OutputPlaylist {
                name: "Paused".to_string(),
                enabled: true,
                paused: true,
                order: PlaylistOrder::Sequential,
                trigger: PlaylistTrigger::Timer { interval_secs: 10 },
                sync_group: None,
                fit_override: None,
                rule: None,
                items: vec![
                    make_item("a", ProceduralPreset::StainedGlass),
                    make_item("b", ProceduralPreset::FluidAurora),
                ],
            },
        );
        let t0 = Instant::now();
        let mut sched = PlaylistScheduler::new();
        sched.sync_with_config(&cfg, t0);
        assert!(
            sched
                .tick_with_hm(&cfg, t0 + Duration::from_secs(60), false, (12, 0))
                .is_empty()
        );
        assert!(
            sched
                .tick_with_hm(&cfg, t0 + Duration::from_secs(60), true, (12, 0))
                .is_empty()
        );
    }
}
