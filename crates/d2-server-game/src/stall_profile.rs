//! Host-loop stall diagnostics.
//!
//! The host loop reports a pass gap of `STALL_REPORT_MILLIS` or more on standard error. This
//! module names where such a pass spent its time: the frame owner opens a [`Frame`], code on
//! that thread wraps its expensive steps in [`span`], and the frame prints its breakdown when it
//! took [`SLOW_FRAME_MILLIS`] or more. Spans opened while no frame is open cost one
//! thread-local lookup and record nothing.
//!
//! Profiling leaves game state unchanged.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// A frame at least this long prints its span breakdown:
/// `slow {label} {number}: {wall} ms (cpu {cpu} ms, process cpu {cpu} ms): {span} {ms} ms [xN],
/// ..., other {ms} ms`. `cpu` is the frame thread's own CPU time, `process cpu` that of every
/// thread of the process; `other` is the time no outermost span covered.
pub const SLOW_FRAME_MILLIS: u128 = 100;

#[derive(Default)]
struct Spans {
    open: bool,
    /// Accumulated time per name, in first-seen order.
    totals: Vec<(&'static str, Duration, u32)>,
    /// Spans open now; a span opened inside another one counts in both.
    depth: u32,
    /// The time of the outermost spans.
    covered: Duration,
}

thread_local! {
    static SPANS: RefCell<Spans> = RefCell::new(Spans::default());
}

/// One profiled frame on this thread. Dropping it ends the frame.
pub struct Frame {
    label: &'static str,
    number: u64,
    started: Instant,
    /// This thread's CPU time at the open (`frame_pacing::thread_cpu_millis`).
    cpu_started: Option<u64>,
    /// The process's CPU time at the open (`frame_pacing::process_cpu_millis`).
    process_cpu_started: Option<u64>,
    threshold: u128,
}

impl Frame {
    /// Opens a profiled frame; `label` and `number` name it in the report.
    pub fn open(label: &'static str, number: u64) -> Self {
        Self::with_threshold(label, number, SLOW_FRAME_MILLIS)
    }

    pub fn with_threshold(label: &'static str, number: u64, threshold: u128) -> Self {
        SPANS.with(|spans| {
            let mut spans = spans.borrow_mut();
            spans.open = true;
            spans.totals.clear();
            spans.depth = 0;
            spans.covered = Duration::ZERO;
        });
        Self {
            label,
            number,
            started: Instant::now(),
            cpu_started: crate::frame_pacing::thread_cpu_millis(),
            process_cpu_started: crate::frame_pacing::process_cpu_millis(),
            threshold,
        }
    }

    /// The breakdown so far, without closing the frame.
    pub fn report(&self) -> String {
        let total = self.started.elapsed();
        SPANS.with(|spans| format_report(self, total, &spans.borrow()))
    }

    /// CPU milliseconds this thread spent since the open, where the platform reports it.
    fn cpu(&self) -> Option<u64> {
        Some(crate::frame_pacing::thread_cpu_millis()?.saturating_sub(self.cpu_started?))
    }

    /// CPU milliseconds the whole process spent since the open, where the platform reports it.
    fn process_cpu(&self) -> Option<u64> {
        Some(crate::frame_pacing::process_cpu_millis()?.saturating_sub(self.process_cpu_started?))
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let total = self.started.elapsed();
        let line = SPANS.with(|spans| {
            let mut spans = spans.borrow_mut();
            spans.open = false;
            let line = (total.as_millis() >= self.threshold).then(|| format_report(self, total, &spans));
            spans.totals.clear();
            line
        });
        if let Some(line) = line {
            eprintln!("{line}");
        }
    }
}

fn format_report(frame: &Frame, total: Duration, spans: &Spans) -> String {
    let mut line = format!("slow {} {}: {} ms", frame.label, frame.number, total.as_millis());
    match (frame.cpu(), frame.process_cpu()) {
        (Some(cpu), Some(process)) => {
            let _ = write!(line, " (cpu {cpu} ms, process cpu {process} ms)");
        }
        (Some(cpu), None) => {
            let _ = write!(line, " (cpu {cpu} ms)");
        }
        _ => {}
    }
    let mut first = true;
    let other = total.saturating_sub(spans.covered);
    let rest = [("other", other, 1)];
    for (name, time, count) in spans.totals.iter().chain(&rest) {
        if time.as_millis() == 0 {
            continue;
        }
        line.push_str(if first { ": " } else { ", " });
        first = false;
        let _ = write!(line, "{name} {} ms", time.as_millis());
        if *count > 1 {
            let _ = write!(line, " x{count}");
        }
    }
    line
}

/// A timed step; it adds its time to `name` when dropped.
pub struct Span {
    name: &'static str,
    started: Option<Instant>,
    outermost: bool,
}

/// Starts a timed step of the open frame, if any.
pub fn span(name: &'static str) -> Span {
    let (open, outermost) = SPANS.with(|spans| {
        let mut spans = spans.borrow_mut();
        if !spans.open {
            return (false, false);
        }
        spans.depth += 1;
        (true, spans.depth == 1)
    });
    Span {
        name,
        started: open.then(Instant::now),
        outermost,
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(started) = self.started else { return };
        let time = started.elapsed();
        SPANS.with(|spans| {
            let mut spans = spans.borrow_mut();
            if !spans.open {
                return;
            }
            spans.depth = spans.depth.saturating_sub(1);
            if self.outermost {
                spans.covered += time;
            }
            match spans.totals.iter_mut().find(|(name, ..)| *name == self.name) {
                Some((_, total, count)) => {
                    *total += time;
                    *count += 1;
                }
                None => spans.totals.push((self.name, time, 1)),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_accumulate_only_inside_an_open_frame() {
        {
            let _outside = span("outside");
        }
        let frame = Frame::with_threshold("t", 0, u128::MAX);
        for _ in 0..2 {
            let _step = span("step");
            std::thread::sleep(Duration::from_millis(2));
        }
        let report = frame.report();
        assert!(report.contains("step"), "{report}");
        assert!(report.contains("x2"), "{report}");
        assert!(!report.contains("outside"), "{report}");
    }

    #[test]
    fn time_outside_the_outermost_spans_is_reported_as_other() {
        let frame = Frame::with_threshold("t", 0, u128::MAX);
        {
            let _outer = span("outer");
            let _inner = span("inner");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(30));
        let report = frame.report();
        assert!(report.contains("outer") && report.contains("inner"), "{report}");
        let other: u64 = report
            .split_once("other ")
            .and_then(|(_, rest)| rest.split_once(" ms"))
            .and_then(|(millis, _)| millis.parse().ok())
            .unwrap_or_else(|| panic!("no other share in {report}"));
        assert!(other >= 30, "{report}");
    }
}
