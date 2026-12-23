//! The callback bodies must not allocate or free memory (Plan 2, AGENTS.md audio rules).
//!
//! Counts allocations on the calling thread only. It covers `process_output_callback_*`
//! and `process_input_callback_converted`, not the CPAL closures that call them, and it
//! does not detect locks, file access or logging that happens not to allocate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use std::sync::atomic::Ordering;

use rtrb::RingBuffer;
use rusty_voice_audio::engine::{
    process_input_callback_converted, process_output_callback_converted,
    process_output_callback_f32,
};
use rusty_voice_audio::{CapturedSample, MonitorSample, OutputFrame, SharedCallbackState};

thread_local! {
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    let _ = CALLS.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: every call is passed to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Allocator calls made by `f` on this thread.
fn allocator_calls(f: impl FnOnce()) -> usize {
    let before = CALLS.with(Cell::get);
    f();
    CALLS.with(Cell::get) - before
}

#[test]
fn the_counter_sees_an_allocation() {
    assert!(allocator_calls(|| drop(black_box(vec![0_u8; 64]))) >= 2);
}

fn frame(generation_id: u64, flags: u8) -> OutputFrame {
    OutputFrame {
        left: 0.2,
        right: 0.2,
        generation_id,
        song_sec: 0.0,
        flags,
    }
}

#[test]
fn the_output_callback_does_not_allocate() {
    let shared = SharedCallbackState::new();
    shared.flush_below_generation.store(2, Ordering::Release);
    shared.monitoring_enabled.store(true, Ordering::Release);
    let (mut frames, mut consumer) = RingBuffer::new(1024);
    let (mut monitor, monitor_cons) = RingBuffer::new(1024);
    // Room for one event, so the full queue is covered too.
    let (mut pres_prod, _pres_cons) = RingBuffer::new(1);
    // Stale frames, a loop end and a new pass; then the queue runs dry.
    for i in 0..300_u64 {
        let generation_id = 1 + i / 100;
        let flags = if i == 199 {
            rusty_voice_audio::engine::OUTPUT_FLAG_LOOP_END
        } else {
            0
        };
        frames.push(frame(generation_id, flags)).unwrap();
        monitor
            .push(MonitorSample {
                sample: 0.1,
                generation_id,
            })
            .unwrap();
    }
    let mut monitor_cons = Some(monitor_cons);
    let mut stereo = vec![0.0_f32; 256 * 2];
    let mut mono = vec![0_i16; 256];
    let calls = allocator_calls(|| {
        process_output_callback_f32(
            &mut stereo,
            2,
            &mut consumer,
            &mut monitor_cons,
            &mut pres_prod,
            &shared,
            Some(0),
            Some(0),
        );
        process_output_callback_converted(
            &mut mono,
            1,
            &mut consumer,
            &mut monitor_cons,
            &mut pres_prod,
            &shared,
            None,
            None,
            |s| (s * 32_767.0) as i16,
        );
    });
    assert_eq!(calls, 0);
    assert!(stereo[0] > 0.0, "audio was rendered");
    assert!(shared.underrun_count.load(Ordering::Relaxed) > 0);
}

#[test]
fn the_input_callback_does_not_allocate_even_when_its_queue_is_full() {
    let shared = SharedCallbackState::new();
    let (mut producer, consumer) = RingBuffer::<CapturedSample>::new(128);
    let block = [100_i16; 256 * 2];
    let calls = allocator_calls(|| {
        process_input_callback_converted(&block, 2, 1, &mut producer, &shared, Some(0), |s| {
            f32::from(s) / 32_768.0
        });
    });
    assert_eq!(calls, 0);
    assert_eq!(consumer.slots(), 128);
    assert_eq!(shared.overrun_count.load(Ordering::Relaxed), 1);
}
