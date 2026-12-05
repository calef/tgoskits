//! Tests of the block search that preallocation runs.

use alloc::{boxed::Box, collections::BTreeMap};
use core::cell::Cell;

use super::*;
use crate::{
    BLOCK_SIZE, DeviceCapabilities, DeviceGeometry, Ext4Timestamp, SectorId,
    dir::get_inode_with_num, file::mkfile, mkfs, runtime::Clock,
};

const BLOCK: u64 = BLOCK_SIZE as u64;

/// A device that stores only the blocks written to it and reads zeros
/// elsewhere, so a filesystem of several allocation groups stays small.
struct SparseDevice {
    blocks: BTreeMap<u64, Box<[u8]>>,
    total_blocks: u64,
    /// Seconds since the epoch; every reading of the clock advances it.
    seconds: Cell<i64>,
}

impl BlockIo for SparseDevice {
    fn write(&mut self, buffer: &[u8], sector: SectorId, _count: u32) -> Ext4Result<()> {
        for (index, chunk) in buffer.chunks(BLOCK_SIZE).enumerate() {
            let block = sector.raw() + index as u64;
            if block >= self.total_blocks {
                return Err(Ext4Error::io());
            }
            self.blocks.insert(block, chunk.into());
        }
        Ok(())
    }

    fn read(&mut self, buffer: &mut [u8], sector: SectorId, _count: u32) -> Ext4Result<()> {
        for (index, chunk) in buffer.chunks_mut(BLOCK_SIZE).enumerate() {
            let block = sector.raw() + index as u64;
            if block >= self.total_blocks {
                return Err(Ext4Error::io());
            }
            match self.blocks.get(&block) {
                Some(stored) => chunk.copy_from_slice(stored),
                None => chunk.fill(0),
            }
        }
        Ok(())
    }

    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(BLOCK_SIZE as u32, self.total_blocks)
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

impl Clock for SparseDevice {
    fn now(&self) -> Ext4Result<Ext4Timestamp> {
        let seconds = self.seconds.get();
        self.seconds.set(seconds + 1);
        Ok(Ext4Timestamp::new(seconds, 0))
    }
}

type Device = Jbd2Dev<SparseDevice>;

/// Mounts a fresh filesystem of `total_blocks` blocks holding one empty file.
fn mounted(total_blocks: u64) -> (Device, Ext4FileSystem, InodeNumber) {
    let device = SparseDevice {
        blocks: BTreeMap::new(),
        total_blocks,
        seconds: Cell::new(1_700_000_000),
    };
    let mut dev = Jbd2Dev::initial_jbd2dev(0, device, true);
    mkfs(&mut dev).expect("mkfs");
    let mut fs = Ext4FileSystem::mount(&mut dev).expect("mount");
    mkfile(&mut dev, &mut fs, "/f", None, None).expect("mkfile");
    let file = get_inode_with_num(&mut fs, &mut dev, "/f")
        .expect("lookup")
        .expect("present")
        .0;
    (dev, fs, file)
}

fn small() -> (Device, Ext4FileSystem, InodeNumber) {
    mounted(16 * 1024)
}

fn reserve(
    dev: &mut Device,
    fs: &mut Ext4FileSystem,
    file: InodeNumber,
    first_block: u64,
    blocks: u64,
) -> Ext4Result<()> {
    preallocate_inode(
        dev,
        fs,
        file,
        first_block * BLOCK,
        blocks * BLOCK,
        PreallocationOptions::EXTEND_SIZE,
    )
}

#[test]
fn a_preallocation_can_write_a_dirty_bitmap_out_of_a_full_cache() {
    let (mut dev, mut fs, file) = small();
    fs.bitmap_cache = crate::cache::bitmap::BitmapCache::new(1);
    fs.alloc_inode(&mut dev).expect("dirty the inode bitmap");
    reserve(&mut dev, &mut fs, file, 0, 2).expect("reserve");
}

/// Searching fragmented groups must not write out dirty bitmaps of earlier
/// operations: the handle has no credits for more than one per changed group.
#[cfg(feature = "USE_MULTILEVEL_CACHE")]
#[test]
fn a_search_of_many_fragmented_groups_stays_within_the_handle() {
    let (mut dev, mut fs, file) = mounted(90 * 32 * 1024);
    for group in 0..45 {
        let free = fs.group_descs[group].free_blocks_count();
        let blocks = fs.alloc_blocks(&mut dev, free).expect("fill the group");
        for back in [2, 4, 6, 8] {
            fs.free_block(&mut dev, blocks[blocks.len() - back])
                .expect("free isolated blocks");
        }
    }
    fs.bitmap_cache.flush_all(&mut dev).expect("clean bitmaps");
    fs.bitmap_cache = crate::cache::bitmap::BitmapCache::new(45);
    for group in 45..90 {
        let free = fs.group_descs[group].free_blocks_count();
        let left = if group == 89 { 10 } else { 0 };
        fs.alloc_blocks(&mut dev, free - left)
            .expect("dirty a bitmap");
    }
    assert_eq!(fs.bitmap_cache.stats().dirty_entries, 45);

    reserve(&mut dev, &mut fs, file, 0, 3).expect("the last group has ten adjacent blocks");

    assert_eq!(fs.group_descs[89].free_blocks_count(), 7);
}
