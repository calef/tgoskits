//! Tests for collapse and insert range: the request checks, the extent
//! transform, and the count of replacement tree nodes.

use alloc::{vec, vec::Vec};

use super::*;
use crate::{
    BLOCK_SIZE, DeviceCapabilities, DeviceGeometry, Ext4Timestamp, SectorId,
    dir::get_inode_with_num, mkfile, mkfs, read_file, runtime::Clock,
};

struct MemoryDevice {
    bytes: Vec<u8>,
}

impl BlockIo for MemoryDevice {
    fn write(&mut self, buffer: &[u8], sector: SectorId, _count: u32) -> Ext4Result<()> {
        let start = sector.as_usize()? * BLOCK_SIZE;
        self.bytes
            .get_mut(start..start + buffer.len())
            .ok_or_else(Ext4Error::io)?
            .copy_from_slice(buffer);
        Ok(())
    }

    fn read(&mut self, buffer: &mut [u8], sector: SectorId, _count: u32) -> Ext4Result<()> {
        let start = sector.as_usize()? * BLOCK_SIZE;
        buffer.copy_from_slice(
            self.bytes
                .get(start..start + buffer.len())
                .ok_or_else(Ext4Error::io)?,
        );
        Ok(())
    }

    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(BLOCK_SIZE as u32, (self.bytes.len() / BLOCK_SIZE) as u64)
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

type Device = Jbd2Dev<MemoryDevice>;

const BLOCK: u64 = BLOCK_SIZE as u64;

fn mounted() -> (Device, Ext4FileSystem) {
    let device = MemoryDevice {
        bytes: vec![0; 16 * 1024 * BLOCK_SIZE],
    };
    let mut journal = Jbd2Dev::initial_jbd2dev(0, device, true);
    mkfs(&mut journal).expect("mkfs");
    let filesystem = Ext4FileSystem::mount(&mut journal).expect("mount");
    (journal, filesystem)
}

fn number(fs: &mut Ext4FileSystem, dev: &mut Device, path: &str) -> InodeNumber {
    get_inode_with_num(fs, dev, path)
        .expect("lookup")
        .expect("present")
        .0
}

/// `blocks` blocks of data, each filled with its own index plus one.
fn numbered_blocks(blocks: u8) -> Vec<u8> {
    (1..=blocks).flat_map(|fill| [fill; BLOCK_SIZE]).collect()
}

/// A mounted filesystem holding `/f` with `blocks` numbered blocks.
fn numbered_file(blocks: u8) -> (Device, Ext4FileSystem, InodeNumber) {
    let (mut dev, mut fs) = mounted();
    mkfile(
        &mut dev,
        &mut fs,
        "/f",
        Some(&numbered_blocks(blocks)),
        None,
    )
    .unwrap();
    let file = number(&mut fs, &mut dev, "/f");
    (dev, fs, file)
}

/// The fill byte of each block of `/f`.
fn block_fills(fs: &mut Ext4FileSystem, dev: &mut Device) -> Vec<u8> {
    let bytes = read_file(dev, fs, "/f", 1 << 20).unwrap();
    assert_eq!(bytes.len() % BLOCK_SIZE, 0);
    bytes
        .chunks(BLOCK_SIZE)
        .map(|block| {
            assert!(block.iter().all(|byte| *byte == block[0]));
            block[0]
        })
        .collect()
}

/// Leaves a dirty inode bitmap in a cache that holds one bitmap, so that the
/// next block bitmap to load writes it out.
fn fill_the_cache_with_a_dirty_bitmap(fs: &mut Ext4FileSystem, dev: &mut Device) {
    fs.bitmap_cache = crate::cache::bitmap::BitmapCache::new(1);
    fs.alloc_inode(dev).unwrap();
}

#[test]
fn a_shift_can_write_a_dirty_bitmap_out_of_a_full_cache() {
    let (mut dev, mut fs, file) = numbered_file(4);
    fill_the_cache_with_a_dirty_bitmap(&mut fs, &mut dev);
    collapse_range_inode(&mut dev, &mut fs, file, BLOCK, 2 * BLOCK).unwrap();
    assert_eq!(block_fills(&mut fs, &mut dev), [1, 4]);

    let (mut dev, mut fs, file) = numbered_file(3);
    fill_the_cache_with_a_dirty_bitmap(&mut fs, &mut dev);
    insert_range_inode(&mut dev, &mut fs, file, 2 * BLOCK, 2 * BLOCK).unwrap();
    assert_eq!(block_fills(&mut fs, &mut dev), [1, 2, 0, 0, 3]);
}

#[test]
fn a_shift_has_a_write_out_credit_only_when_the_cache_can_be_full() {
    let (_, mut fs, _) = numbered_file(1);
    let plan = ShiftedExtentPlan {
        mappings: Vec::new(),
        released_data: vec![(AbsoluteBN::new(1), 1)],
        old_external_blocks: Vec::new(),
    };
    let credits = |fs: &Ext4FileSystem| shifted_extent_transaction_credits(fs, &plan).unwrap();
    assert_eq!(credits(&fs), TransactionCredits::metadata(4));
    fs.bitmap_cache = crate::cache::bitmap::BitmapCache::new(1);
    assert_eq!(credits(&fs), TransactionCredits::metadata(5));
}
