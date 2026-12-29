//! Exercise the real table layout and eviction policy without a GL context.
#[path = "../../../engines/genez-servo/vendor/webrender/src/renderer/frame_data.rs"]
mod frame_data;

use frame_data::{allocation_rows, should_evict, transfer_size};

const PITCH: usize = 1024;

#[test]
fn tight_single_rows_keep_all_valid_handles_and_multi_row_pitch() {
    for n in 0..=4 * PITCH + 1 {
        let (width, height) = transfer_size(n, PITCH);
        assert!(width <= PITCH && width * height >= n);
        assert_eq!(height, n.div_ceil(PITCH));
        if n <= PITCH {
            assert_eq!(width * height, n);
        } else {
            assert_eq!(width, PITCH);
            assert!(width * height - n < PITCH);
        }
    }
}

#[test]
fn a_small_live_table_does_not_evict_its_only_possible_allocation() {
    let mut age = 0;
    for frame in 0..1440 {
        let rows = 1 + frame % 3;
        assert_eq!(allocation_rows(rows), 8);
        assert!(!should_evict(8, rows, &mut age));
    }
}

#[test]
fn unused_and_oversized_storage_expires_only_after_consecutive_frames() {
    for (allocated, needed) in [(8, 0), (16, 3), (32, 13)] {
        let mut age = 0;
        for _ in 0..10 {
            assert!(!should_evict(allocated, needed, &mut age));
        }
        assert!(!should_evict(allocated, allocated, &mut age));
        for _ in 0..10 {
            assert!(!should_evict(allocated, needed, &mut age));
        }
        assert!(should_evict(allocated, needed, &mut age));
        assert_eq!(age, 0);
    }
    assert_eq!(allocation_rows(9), 16);
    assert_eq!(allocation_rows(33), 40);
}
