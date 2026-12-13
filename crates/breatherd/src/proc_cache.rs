use std::collections::HashMap;

use crate::jobs::Proc;

// MAXCOMLEN; kinfo_proc stores one more byte for the NUL.
pub const COMM_LEN: usize = 16;

/// One row of the kernel process table. `comm` changes on exec, so it is part of the
/// identity: a shell that execs into `node` gets its argv read again.
pub struct Entry {
    pub pid: i32,
    pub ppid: i32,
    pub started_ms: i64,
    pub comm: [u8; COMM_LEN],
}

pub enum Resolved {
    Gone,
    /// `cache: false` asks for another read next scan (e.g. argv could not be read yet).
    Found {
        name: String,
        argv: Vec<String>,
        has_tty: bool,
        cache: bool,
    },
}

type Key = (i32, i64, [u8; COMM_LEN]);

struct Known {
    name: String,
    argv: Vec<String>,
    has_tty: bool,
    seen: u64,
}

/// Name and argv per live process, so a scan reads them only for processes it has not seen.
#[derive(Default)]
pub struct ProcCache {
    known: HashMap<Key, Known>,
    generation: u64,
}

impl ProcCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.known.len()
    }

    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }

    /// Processes for `entries`, without cwd and footprint. Entries that vanished are
    /// dropped from the cache.
    pub fn refresh(
        &mut self,
        entries: impl IntoIterator<Item = Entry>,
        mut resolve: impl FnMut(&Entry) -> Resolved,
    ) -> Vec<Proc> {
        self.generation += 1;
        let generation = self.generation;
        let mut out = Vec::new();
        for entry in entries {
            let key = (entry.pid, entry.started_ms, entry.comm);
            let (name, argv, has_tty) = match self.known.get_mut(&key) {
                Some(known) => {
                    known.seen = generation;
                    (known.name.clone(), known.argv.clone(), known.has_tty)
                }
                None => match resolve(&entry) {
                    Resolved::Gone => continue,
                    Resolved::Found {
                        name,
                        argv,
                        has_tty,
                        cache,
                    } => {
                        if cache {
                            let known = Known {
                                name: name.clone(),
                                argv: argv.clone(),
                                has_tty,
                                seen: generation,
                            };
                            self.known.insert(key, known);
                        }
                        (name, argv, has_tty)
                    }
                },
            };
            out.push(Proc {
                pid: entry.pid,
                ppid: entry.ppid,
                name,
                argv,
                cwd: None,
                footprint: 0,
                cpu_ns: 0,
                disk_written: 0,
                out_bytes: None,
                started_ms: entry.started_ms,
                has_tty,
            });
        }
        self.known.retain(|_, known| known.seen == generation);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: i32, ppid: i32, comm: &str) -> Entry {
        let mut bytes = [0u8; COMM_LEN];
        bytes[..comm.len()].copy_from_slice(comm.as_bytes());
        Entry {
            pid,
            ppid,
            started_ms: 1000 + i64::from(pid),
            comm: bytes,
        }
    }

    fn found(e: &Entry, cache: bool) -> Resolved {
        Resolved::Found {
            name: format!("p{}", e.pid),
            argv: vec![format!("arg{}", e.pid)],
            has_tty: e.pid == 2,
            cache,
        }
    }

    #[test]
    fn reads_each_process_once() {
        let mut cache = ProcCache::new();
        let mut reads = 0;
        for _ in 0..3 {
            let procs = cache.refresh([entry(1, 0, "zsh"), entry(2, 1, "node")], |e| {
                reads += 1;
                found(e, true)
            });
            assert_eq!(procs.len(), 2);
            assert_eq!(procs[1].argv, ["arg2"]);
            assert_eq!(procs[1].name, "p2");
            assert_eq!(procs[1].ppid, 1);
            assert_eq!(procs[1].cwd, None);
            assert_eq!(procs[1].footprint, 0);
            assert!(procs[1].has_tty && !procs[0].has_tty);
        }
        assert_eq!(reads, 2);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn exec_reads_again() {
        let mut cache = ProcCache::new();
        let mut reads = 0;
        cache.refresh([entry(5, 1, "sh")], |e| {
            reads += 1;
            found(e, true)
        });
        cache.refresh([entry(5, 1, "node")], |e| {
            reads += 1;
            found(e, true)
        });
        assert_eq!(reads, 2);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn ppid_follows_the_kernel_after_reparenting() {
        let mut cache = ProcCache::new();
        cache.refresh([entry(5, 4, "node")], |e| found(e, true));
        let procs = cache.refresh([entry(5, 1, "node")], |_| panic!("cached"));
        assert_eq!(procs[0].ppid, 1);
    }

    #[test]
    fn vanished_processes_are_pruned() {
        let mut cache = ProcCache::new();
        cache.refresh([entry(1, 0, "a"), entry(2, 0, "b")], |e| found(e, true));
        cache.refresh([entry(1, 0, "a")], |e| found(e, true));
        assert_eq!(cache.len(), 1);
        cache.refresh([], |e| found(e, true));
        assert!(cache.is_empty());
    }

    #[test]
    fn gone_is_skipped_and_uncached_is_retried() {
        let mut cache = ProcCache::new();
        let mut reads = 0;
        for _ in 0..2 {
            let procs = cache.refresh([entry(1, 0, "a"), entry(2, 0, "b")], |e| {
                reads += 1;
                if e.pid == 1 {
                    Resolved::Gone
                } else {
                    found(e, false)
                }
            });
            assert_eq!(procs.len(), 1);
            assert_eq!(procs[0].pid, 2);
        }
        assert_eq!(reads, 4);
        assert!(cache.is_empty());
    }
}
