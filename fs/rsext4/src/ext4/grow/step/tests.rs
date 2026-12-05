//! Tests for the geometry one growth step chooses.

use super::*;
use crate::{
    Clock, DeviceCapabilities, DeviceGeometry, Ext4Timestamp, MkfsOptions, SectorId,
    error::ErrorContext, mkfs_with_options,
};

const BLOCK: usize = 1024;

struct MemoryDevice {
    bytes: Vec<u8>,
}

impl BlockIo for MemoryDevice {
    fn write(&mut self, buffer: &[u8], sector: SectorId, _count: u32) -> Ext4Result<()> {
        let start = sector.as_usize()? * BLOCK;
        self.bytes
            .get_mut(start..start + buffer.len())
            .ok_or_else(Ext4Error::io)?
            .copy_from_slice(buffer);
        Ok(())
    }

    fn read(&mut self, buffer: &mut [u8], sector: SectorId, _count: u32) -> Ext4Result<()> {
        let start = sector.as_usize()? * BLOCK;
        buffer.copy_from_slice(
            self.bytes
                .get(start..start + buffer.len())
                .ok_or_else(Ext4Error::io)?,
        );
        Ok(())
    }

    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(BLOCK as u32, (self.bytes.len() / BLOCK) as u64)
    }

    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities {
            flush: true,
            ..DeviceCapabilities::default()
        }
    }

    fn flush(&mut self) -> Ext4Result<()> {
        Ok(())
    }
}

impl Clock for MemoryDevice {
    fn now(&self) -> Ext4Result<Ext4Timestamp> {
        Ok(Ext4Timestamp::new(1_700_000_000, 0))
    }
}

/// Makes a 1 KiB-block filesystem of `before` blocks, then extends the device to `after`.
fn grown_device(before: usize, after: usize) -> Jbd2Dev<MemoryDevice> {
    let device = MemoryDevice {
        bytes: vec![0; before * BLOCK],
    };
    let mut journal = Jbd2Dev::initial_jbd2dev(0, device, true);
    mkfs_with_options(
        &mut journal,
        MkfsOptions {
            block_size: BLOCK as u32,
            ..MkfsOptions::default()
        },
    )
    .expect("mkfs");
    let mut device = journal.into_inner();
    device.bytes.resize(after * BLOCK, 0);
    let mut journal = Jbd2Dev::initial_jbd2dev(0, device, true);
    journal
        .set_filesystem_block_size(BLOCK)
        .expect("block size");
    journal
}

fn operation<T>(result: Ext4Result<T>) -> &'static str {
    let Err(error) = result else {
        panic!("the call must be refused");
    };
    match error.context() {
        Some(ErrorContext::Operation { op }) => op,
        _ => panic!("the error names its operation"),
    }
}

fn mounted(before: usize, after: usize) -> (Jbd2Dev<MemoryDevice>, Ext4FileSystem) {
    let mut journal = grown_device(before, after);
    let fs = Ext4FileSystem::mount(&mut journal).expect("mount");
    (journal, fs)
}

#[test]
fn a_target_that_does_not_lie_beyond_the_geometry_is_refused() {
    let (_journal, fs) = mounted(12000, 30000);
    for target in [12000, 11999] {
        assert_eq!(
            operation(next_geometry(&fs.superblock, target, 1_000_000)),
            "grow:target_not_beyond_geometry"
        );
    }
    // One block more is a step.
    let next = next_geometry(&fs.superblock, 12001, 1_000_000).unwrap();
    assert_eq!(next.blocks_count(), 12001);
}
