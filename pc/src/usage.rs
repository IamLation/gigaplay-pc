use std::{
    collections::HashMap,
    fmt::{self, Display, Formatter},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use windows_sys::{
    Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation},
    Win32::{
        Foundation::STATUS_INFO_LENGTH_MISMATCH,
        System::{
            Performance::{
                PDH_MORE_DATA, PDH_RAW_COUNTER_ITEM_W, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetRawCounterArrayW, PdhOpenQueryW,
            },
            WindowsProgramming::{QueryUnbiasedInterruptTime, SYSTEM_PROCESS_INFORMATION},
        },
    },
};

const SUNSHINE: [&str; 2] = ["sunshine.exe", "sunshinesvc.exe"];
const LOOK_WITHIN: Duration = Duration::from_secs(10);
static LOOKING: AtomicBool = AtomicBool::new(false);

/// Times in 100 ns.
#[derive(Default)]
pub struct Look {
    awake: u64,
    processor: HashMap<u32, u64>,
    graphics: Option<HashMap<String, u64>>,
    memory: u64,
}

#[derive(Debug, PartialEq)]
pub struct Used {
    pub awake: Duration,
    pub processor: f64,
    pub graphics: Option<f64>,
    pub memory_mb: u64,
}

impl Display for Used {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        let graphics = self.graphics.map_or("unknown".to_string(), |share| format!("{share:.2}%"));
        let minutes = self.awake.as_secs_f64() / 60.0;
        write!(f, "{minutes:.0} min, processor {:.2}%, graphics {graphics}, memory {} MB", self.processor, self.memory_mb)
    }
}

pub async fn sunshine() -> Option<Look> {
    one_at_a_time(|| look(&SUNSHINE), LOOK_WITHIN).await
}

async fn one_at_a_time(look: impl FnOnce() -> Option<Look> + Send + 'static, within: Duration) -> Option<Look> {
    if LOOKING.swap(true, Ordering::SeqCst) {
        return None;
    }
    let (done, looked) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let seen = look();
        LOOKING.store(false, Ordering::SeqCst);
        let _ = done.send(seen);
    });
    tokio::time::timeout(within, looked).await.ok()?.ok()?
}

impl Look {
    pub fn since(&self, before: &Look) -> Used {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        self.since_on(before, cores)
    }

    fn since_on(&self, before: &Look, cores: usize) -> Used {
        let awake = self.awake.saturating_sub(before.awake).max(1);
        let percent = |time: u64| time as f64 / awake as f64 * 100.0;
        let processor: u64 = self.processor.iter().map(|(pid, now)| now.saturating_sub(before.processor.get(pid).copied().unwrap_or(0))).sum();
        let graphics = self.graphics.as_ref().zip(before.graphics.as_ref());
        Used {
            awake: Duration::from_nanos(awake * 100),
            processor: percent(processor) / cores as f64,
            graphics: graphics
                .map(|(now, before)| percent(now.iter().map(|(engine, now)| now.saturating_sub(before.get(engine).copied().unwrap_or(0))).max().unwrap_or(0))),
            memory_mb: self.memory >> 20,
        }
    }
}

fn look(names: &[&str]) -> Option<Look> {
    let mut awake = 0;
    unsafe { QueryUnbiasedInterruptTime(&mut awake) };
    let (processor, memory) = processes(names).filter(|(found, _)| !found.is_empty())?;
    let graphics = graphics(&processor);
    Some(Look { awake, processor, graphics, memory })
}

/// From Windows' list of all processes: this service may not open Sunshine's.
fn processes(names: &[&str]) -> Option<(HashMap<u32, u64>, u64)> {
    // In u64s: each entry starts on 8 bytes.
    let mut list = vec![0u64; 1 << 16];
    let mut status = STATUS_INFO_LENGTH_MISMATCH;
    for _ in 0..5 {
        let mut needed = 0;
        status = unsafe { NtQuerySystemInformation(SystemProcessInformation, list.as_mut_ptr().cast(), (list.len() * 8) as u32, &mut needed) };
        if status != STATUS_INFO_LENGTH_MISMATCH {
            break;
        }
        list = vec![0; list.len().max(needed as usize / 8) + (1 << 14)];
    }
    if status != 0 {
        return None;
    }
    let (mut processor, mut memory, mut at) = (HashMap::new(), 0, 0);
    loop {
        let entry = unsafe { &*list.as_ptr().cast::<u8>().add(at).cast::<SYSTEM_PROCESS_INFORMATION>() };
        let name = if entry.ImageName.Buffer.is_null() {
            String::new()
        } else {
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(entry.ImageName.Buffer, entry.ImageName.Length as usize / 2) })
        };
        if names.iter().any(|wanted| wanted.eq_ignore_ascii_case(&name)) {
            // Reserved1 holds the private memory at 0, the user time at 32 and the kernel time at 40.
            let field = |from: usize| entry.Reserved1[from..from + 8].try_into().map_or(0, u64::from_ne_bytes);
            processor.insert(entry.UniqueProcessId as usize as u32, field(32) + field(40));
            memory += field(0);
        }
        if entry.NextEntryOffset == 0 {
            return Some((processor, memory));
        }
        at += entry.NextEntryOffset as usize;
    }
}

struct Query(isize);

impl Drop for Query {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.0) };
    }
}

fn graphics(of: &HashMap<u32, u64>) -> Option<HashMap<String, u64>> {
    let path = crate::win::wide(r"\GPU Engine(*)\Running Time");
    let (mut query, mut counter) = (0, 0);
    if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
        return None;
    }
    let query = Query(query);
    if unsafe { PdhAddEnglishCounterW(query.0, path.as_ptr(), 0, &mut counter) } != 0 || unsafe { PdhCollectQueryData(query.0) } != 0 {
        return None;
    }
    let (mut size, mut count) = (0, 0);
    if unsafe { PdhGetRawCounterArrayW(counter, &mut size, &mut count, std::ptr::null_mut()) } != PDH_MORE_DATA {
        return None;
    }
    // The names come behind the items, in the same buffer.
    let mut items = Vec::<PDH_RAW_COUNTER_ITEM_W>::with_capacity((size as usize).div_ceil(size_of::<PDH_RAW_COUNTER_ITEM_W>()));
    if unsafe { PdhGetRawCounterArrayW(counter, &mut size, &mut count, items.as_mut_ptr()) } != 0 {
        return None;
    }
    unsafe { items.set_len(count as usize) };
    let ours = items.iter().filter_map(|item| {
        let name = unsafe { crate::win::text(item.szName) };
        let pid = name.strip_prefix("pid_")?.split('_').next()?.parse().ok()?;
        of.contains_key(&pid).then(|| (name, item.RawValue.FirstValue.max(0) as u64))
    });
    Some(ours.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 10_000_000;

    #[test]
    fn a_share_is_of_the_time_the_pc_was_awake() {
        let look = |awake: u64, processor: &[(u32, u64)], graphics: &[(&str, u64)]| Look {
            awake: awake * SECOND,
            processor: processor.iter().map(|&(pid, secs)| (pid, secs * SECOND)).collect(),
            graphics: Some(graphics.iter().map(|&(engine, secs)| (engine.to_string(), secs * SECOND)).collect()),
            memory: 61 << 20,
        };
        let before = look(1000, &[(7, 50), (8, 1)], &[("pid_7_eng_0", 20), ("pid_7_eng_1", 5)]);
        let after = look(1200, &[(7, 66), (9, 16)], &[("pid_7_eng_0", 21), ("pid_7_eng_1", 9)]);
        let used = after.since_on(&before, 8);
        assert_eq!(used, Used { awake: Duration::from_secs(200), processor: 2.0, graphics: Some(2.0), memory_mb: 61 });
        assert_eq!(used.to_string(), "3 min, processor 2.00%, graphics 2.00%, memory 61 MB");
        let unknown = Look { graphics: None, ..before };
        assert_eq!(after.since_on(&unknown, 8).graphics, None, "not all it ever used");
    }

    #[test]
    fn no_look_starts_while_one_is_out() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (go_on, hangs) = std::sync::mpsc::channel::<()>();
        let hung = move || {
            let _ = hangs.recv();
            Some(Look::default())
        };
        assert!(runtime.block_on(one_at_a_time(hung, Duration::from_millis(50))).is_none(), "given up");
        assert!(runtime.block_on(one_at_a_time(|| Some(Look::default()), LOOK_WITHIN)).is_none(), "not even started");
        go_on.send(()).unwrap();
        while LOOKING.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(runtime.block_on(one_at_a_time(|| Some(Look::default()), LOOK_WITHIN)).is_some());
    }

    #[test]
    fn this_programs_own_use_is_read() {
        let name = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_uppercase();
        let me = std::process::id();
        let before = look(&[&name]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        while processes(&[&name]).unwrap().0[&me] < before.processor[&me] + SECOND / 10 {}
        let used = look(&[&name]).unwrap().since(&before);
        assert!(used.processor > 0.0 && used.memory_mb > 0 && used.awake >= Duration::from_millis(150), "{used}");
        assert!(look(&["gigaplay-no-such-program.exe"]).is_none());
    }
}
