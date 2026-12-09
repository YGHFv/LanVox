//! Mount as a child of clock::tests to reuse its existing thread-local global
//! allocator probe. Do NOT install a second global allocator for the bridge.
use super::allocation_probe;
use crate::render_reference::{
    LinearCaptureSpan, NativeDuplexFormat, NativeSupport, ReferenceBinding,
};
use crate::{AudioControls, AudioPipelineConfig};

#[test]
fn reference_callback_additions_allocate_nothing_on_success_full_or_retired() {
    let sanity = allocation_probe::measure(|| {
        let mut memory = Vec::<u8>::with_capacity(11);
        memory.push(1);
        memory.reserve(200);
        std::hint::black_box(&memory);
        drop(memory);
    });
    assert!(sanity.allocations > 0 && sanity.reallocations > 0 && sanity.deallocations > 0);
    let zeroed = allocation_probe::measure(|| {
        let memory = vec![0u64; 17];
        std::hint::black_box(&memory);
        drop(memory);
    });
    assert!(zeroed.zeroed_allocations > 0 && zeroed.deallocations > 0);

    for mode in 0..3 {
        let mut endpoints = ReferenceBinding::new_unaligned(NativeDuplexFormat {
            input_rate_hz: 48_000,
            input_channels: 1,
            output_rate_hz: 48_000,
            output_channels: 2,
        })
        .unwrap();
        let controls = AudioControls::new(&AudioPipelineConfig::default());
        let stamp = controls.capture_stamp().unwrap();
        let origin = endpoints.input.next_frame().unwrap();
        let segment = endpoints.input.begin_segment(&stamp, origin);
        for _ in 1..960 {
            endpoints.input.next_frame().unwrap();
        }
        let span = LinearCaptureSpan {
            native_origin: 0,
            produced_48k_start: 0,
            produced_48k_end: 960,
            support: NativeSupport {
                first: 0,
                last: 959,
            },
            first_phase: 0.0,
            last_phase: 959.0,
        };
        let data = [0.125f32; 480];
        if mode == 1 {
            for _ in 0..64 {
                let reservation = endpoints.writer.begin_callback(240).unwrap();
                endpoints.writer.record_final(reservation, &data, 2);
            }
        }
        // Retired path must also drop an already-issued ticket without freeing
        // an Arc-backed chunk/context: both are plain values.
        let reservation = endpoints.writer.begin_callback(240).unwrap();
        if mode == 2 {
            endpoints.binding.retire();
        }
        let counts = allocation_probe::measure(|| {
            endpoints.writer.record_final(reservation, &data, 2);
            std::hint::black_box(endpoints.input.next_frame());
            std::hint::black_box(segment.context_for_frame(&endpoints.input, span));
        });
        assert_eq!(
            counts,
            allocation_probe::Counts::default(),
            "callback mode={mode}"
        );
    }
}
