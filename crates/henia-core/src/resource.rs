//! Cached machine measurements and the per-App reservations used by Pool admission.
use std::collections::{HashMap, HashSet};

use henia_protocol::SystemLoad;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const MIB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    Child,
    Cli,
    Work,
}

impl Kind {
    fn bytes(self) -> u64 {
        match self {
            Self::Child => 32 * MIB,
            Self::Cli => 1024 * MIB,
            Self::Work => 64 * MIB,
        }
    }
    fn cpu(self) -> bool {
        !matches!(self, Self::Child)
    }
}

struct Allocation {
    owner: String,
    kind: Kind,
    pid: Option<u32>,
    measured: u64,
    cpu: bool,
    estimated: u64,
}

pub(crate) struct Budget {
    pub load: SystemLoad,
    allocations: HashMap<u64, Allocation>,
    suspended: HashMap<String, usize>,
}

impl Budget {
    pub fn new(load: SystemLoad) -> Self {
        Self {
            load,
            allocations: HashMap::new(),
            suspended: HashMap::new(),
        }
    }
    fn reserve_floor(&self) -> u64 {
        // Leave the OS and interactive applications 20% of RAM, between 512 MiB and 2 GiB.
        (self.load.total_memory_bytes / 5).clamp(512 * MIB, 2048 * MIB)
    }
    fn reservations(&self) -> u64 {
        self.allocations
            .values()
            .map(|a| a.estimated.saturating_sub(a.measured))
            .sum()
    }
    fn estimate(&self, kind: Kind) -> u64 {
        if matches!(kind, Kind::Cli) {
            self.allocations
                .values()
                .filter(|a| matches!(a.kind, Kind::Cli))
                .map(|a| a.measured)
                .max()
                .unwrap_or(0)
                .max(kind.bytes())
        } else {
            kind.bytes()
        }
    }
    fn active(&self) -> u32 {
        self.allocations
            .values()
            .filter(|a| a.cpu && !self.suspended.contains_key(&a.owner))
            .count() as u32
    }
    fn cpu_cap(&self) -> u32 {
        if self.load.cpu_percent >= 90.0 {
            0
        } else if self.load.cpu_percent >= 70.0 {
            (self.load.logical_cpus / 4).max(1)
        } else {
            (self.load.logical_cpus / 2).max(1)
        }
    }
    pub fn reason(&self, kind: Kind) -> Option<String> {
        if self.load.total_memory_bytes == 0 {
            return Some("system memory measurement unavailable".into());
        }
        if self.load.sampled_at != 0
            && crate::now_ms().saturating_sub(self.load.sampled_at) > 10_000
        {
            return Some("system resource sample is stale; waiting for the cached sampler".into());
        }
        let headroom = self
            .load
            .available_memory_bytes
            .saturating_sub(self.reserve_floor())
            .saturating_sub(self.reservations());
        if headroom < self.estimate(kind) {
            return Some(format!(
                "RAM headroom is {} MiB; {} MiB required (OS reserve and pending starts included)",
                headroom / MIB,
                self.estimate(kind) / MIB
            ));
        }
        if self.load.cpu_percent >= 90.0 || (kind.cpu() && self.active() >= self.cpu_cap()) {
            return Some(format!(
                "CPU admission paused: {:.0}% CPU, {} active work/startup leases",
                self.load.cpu_percent,
                self.active()
            ));
        }
        None
    }
    pub fn reserve(&mut self, id: u64, owner: &str, kind: Kind) {
        let estimated = self.estimate(kind);
        self.allocations.insert(
            id,
            Allocation {
                owner: owner.into(),
                kind,
                pid: None,
                measured: 0,
                cpu: kind.cpu(),
                estimated,
            },
        );
    }
    pub fn release(&mut self, id: u64) {
        self.allocations.remove(&id);
    }
    pub fn pid(&mut self, id: u64, pid: u32) {
        if let Some(a) = self.allocations.get_mut(&id) {
            a.pid = Some(pid);
        }
    }
    pub fn settled(&mut self, id: u64) {
        if let Some(a) = self.allocations.get_mut(&id) {
            a.cpu = false;
        }
    }
    pub fn suspend(&mut self, owner: &str) {
        *self.suspended.entry(owner.into()).or_default() += 1;
    }
    pub fn resume(&mut self, owner: &str) {
        if let Some(n) = self.suspended.get_mut(owner) {
            *n -= 1;
            if *n == 0 {
                self.suspended.remove(owner);
            }
        }
    }
    pub fn snapshot(&self) -> SystemLoad {
        let mut load = self.load.clone();
        load.reserved_memory_bytes = self.reservations();
        load.cli_memory_bytes = self.allocations.values().map(|a| a.measured).sum();
        load.active_work = self.active();
        load.admission_reason = self.reason(Kind::Cli).or_else(|| self.reason(Kind::Work));
        load
    }
    pub fn sample_roots(&self) -> Vec<(u64, u32)> {
        self.allocations
            .iter()
            .filter_map(|(id, a)| a.pid.map(|pid| (*id, pid)))
            .collect()
    }
    pub fn apply_sample(&mut self, roots: &[(u64, u32)], sample: Sample) {
        for &(id, pid) in roots {
            if let Some(a) = self.allocations.get_mut(&id).filter(|a| a.pid == Some(pid)) {
                a.measured = sample.measured.get(&pid).copied().unwrap_or(0);
            }
        }
        self.load = sample.load;
    }
    pub fn pressure(&self) -> bool {
        self.load.cpu_percent >= 90.0
            || self
                .load
                .available_memory_bytes
                .saturating_sub(self.reserve_floor())
                .saturating_sub(self.reservations())
                < self.estimate(Kind::Cli)
    }
}

pub(crate) struct Sampler {
    system: Option<System>,
    cpu_ready: bool,
}
pub(crate) struct Sample {
    pub load: SystemLoad,
    pub measured: HashMap<u32, u64>,
}
impl Sampler {
    pub fn new() -> Self {
        Self {
            system: System::new().ok(),
            cpu_ready: false,
        }
    }
    pub fn refresh(&mut self, budget: &mut Budget) {
        let roots = budget.sample_roots();
        if let Some(sample) = self.measure(&roots.iter().map(|(_, pid)| *pid).collect::<Vec<_>>()) {
            budget.apply_sample(&roots, sample);
        }
    }
    pub fn measure(&mut self, roots: &[u32]) -> Option<Sample> {
        let system = self.system.as_mut()?;
        system.refresh_memory();
        system.refresh_cpu_usage();
        if !roots.is_empty() {
            system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().with_memory(),
            );
        }
        let measured = if roots.is_empty() {
            HashMap::new()
        } else {
            tree_memories(system, roots)
        };
        let load = SystemLoad {
            total_memory_bytes: system.total_memory(),
            available_memory_bytes: system.available_memory(),
            // CPU usage needs two spaced counter readings. The first pass only primes it;
            // startup reservations and logical-core admission already bound that first burst.
            cpu_percent: if self.cpu_ready {
                system.global_cpu_usage()
            } else {
                0.0
            },
            logical_cpus: system.cpus().len().max(1) as u32,
            sampled_at: crate::now_ms(),
            reserved_memory_bytes: 0,
            cli_memory_bytes: 0,
            active_work: 0,
            admission_reason: None,
        };
        self.cpu_ready = true;
        Some(Sample { load, measured })
    }
}

fn tree_memories(system: &System, roots: &[u32]) -> HashMap<u32, u64> {
    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, process) in system.processes() {
        if let Some(parent) = process.parent().filter(|p| {
            system
                .process(*p)
                .is_some_and(|parent| parent.start_time() <= process.start_time())
        }) {
            children.entry(parent).or_default().push(*pid);
        }
    }
    roots
        .iter()
        .map(|root| {
            let mut pending = vec![Pid::from_u32(*root)];
            let mut seen = HashSet::new();
            let mut bytes = 0;
            while let Some(pid) = pending.pop() {
                if !seen.insert(pid) {
                    continue;
                }
                bytes += system.process(pid).map_or(0, |p| p.memory());
                pending.extend(children.get(&pid).into_iter().flatten().copied());
            }
            (*root, bytes)
        })
        .collect()
}

pub(crate) fn unknown_load() -> SystemLoad {
    SystemLoad {
        total_memory_bytes: 0,
        available_memory_bytes: 0,
        cpu_percent: 0.0,
        logical_cpus: 1,
        sampled_at: 0,
        reserved_memory_bytes: 0,
        cli_memory_bytes: 0,
        active_work: 0,
        admission_reason: Some("system measurement pending".into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn late_resource_sample_does_not_resurrect_or_replace_leases() {
        let mut budget = Budget::new(load(8, 4096, 0.0, 4));
        budget.reserve(1, "old", Kind::Cli);
        budget.pid(1, 100);
        budget.reserve(2, "reconnected", Kind::Cli);
        budget.pid(2, 200);
        let roots = budget.sample_roots();
        budget.release(1);
        budget.pid(2, 201);
        budget.reserve(3, "new", Kind::Cli);
        budget.pid(3, 100);
        budget.apply_sample(
            &roots,
            Sample {
                load: load(8, 4000, 5.0, 4),
                measured: HashMap::from([(100, 100 * MIB), (200, 200 * MIB)]),
            },
        );
        assert!(!budget.allocations.contains_key(&1));
        assert_eq!(budget.allocations[&2].pid, Some(201));
        assert_eq!(budget.allocations[&2].measured, 0);
        assert_eq!(budget.allocations[&3].measured, 0);
        assert_eq!(budget.snapshot().reserved_memory_bytes, 2 * 1024 * MIB);
    }
    pub(crate) fn load(total_gib: u64, available_mib: u64, cpu: f32, cores: u32) -> SystemLoad {
        SystemLoad {
            total_memory_bytes: total_gib * 1024 * MIB,
            available_memory_bytes: available_mib * MIB,
            cpu_percent: cpu,
            logical_cpus: cores,
            ..unknown_load()
        }
    }
    #[test]
    fn resource_policy_stale_sample_cannot_admit_a_burst() {
        let mut load = load(8, 4096, 10.0, 4);
        load.sampled_at = 1;
        assert!(Budget::new(load)
            .reason(Kind::Cli)
            .unwrap()
            .contains("stale"));
    }

    #[test]
    fn resource_policy_four_and_eight_gib_never_force_a_cli_into_zero_headroom() {
        let small = Budget::new(load(4, 700, 10.0, 2));
        assert!(small.reason(Kind::Cli).unwrap().contains("RAM"));
        let critical = Budget::new(load(8, 0, 10.0, 4));
        assert!(critical.reason(Kind::Child).is_some());
        assert!(critical.reason(Kind::Work).is_some());
        assert!(critical.reason(Kind::Cli).is_some());
        assert!(Budget::new(load(8, 4096, 10.0, 4))
            .reason(Kind::Cli)
            .is_none());
    }
    #[test]
    fn resource_policy_high_cpu_blocks_new_work_and_suspends_parent_for_child() {
        let mut budget = Budget::new(load(8, 4096, 95.0, 2));
        assert!(budget.reason(Kind::Work).unwrap().contains("CPU"));
        assert!(budget.reason(Kind::Child).unwrap().contains("CPU"));
        budget.load.cpu_percent = 10.0;
        budget.reserve(99, "child preparation", Kind::Child);
        assert_eq!(budget.snapshot().active_work, 0);
        budget.reserve(1, "parent", Kind::Work);
        assert!(budget.reason(Kind::Work).is_some());
        budget.suspend("parent");
        assert!(budget.reason(Kind::Work).is_none());
        budget.resume("parent");
        assert!(budget.reason(Kind::Work).is_some());
    }
    #[test]
    fn resource_policy_reservations_cover_burst_and_tree_measurements_are_not_counted_twice() {
        let mut budget = Budget::new(load(8, 3000, 10.0, 8));
        budget.reserve(1, "first", Kind::Cli);
        budget.settled(1);
        assert!(budget.reason(Kind::Cli).is_some());
        budget.allocations.get_mut(&1).unwrap().measured = 1400 * MIB; // CLI plus MCP RSS.
        budget.load.available_memory_bytes -= 1400 * MIB;
        assert_eq!(budget.snapshot().reserved_memory_bytes, 0);
        assert_eq!(budget.snapshot().cli_memory_bytes, 1400 * MIB);
        assert!(budget
            .reason(Kind::Cli)
            .unwrap()
            .contains("1400 MiB required"));
        budget.release(1);
        assert_eq!(budget.snapshot().cli_memory_bytes, 0);
    }
}
