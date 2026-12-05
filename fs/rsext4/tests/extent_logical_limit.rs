//! The last logical block an extent can map, for writes and reservations.
//!
//! An extent ends at or below logical block 2^32 - 1, so the last block a
//! file mapped by extents can hold is 2^32 - 2.

use std::{cell::Cell, collections::BTreeMap};

use rsext4::{
    BLOCK_SIZE, BlockIo, Clock, DeviceCapabilities, DeviceGeometry, Ext4Error, Ext4ErrorKind,
    Ext4FileSystem, Ext4Result, Ext4Timestamp, InodeNumber, Jbd2Dev, PreallocationOptions,
    SectorId, dir, mkfile, mkfs, preallocate_inode, read_file, write_file,
};

const BLOCK: u64 = BLOCK_SIZE as u64;
/// The highest logical block an extent can map.
const LAST_LOGICAL: u64 = u32::MAX as u64 - 1;

/// A device that stores only the blocks written to it and reads zeros
/// elsewhere.
struct SparseDevice {
    blocks: BTreeMap<u64, Box<[u8]>>,
    total_blocks: u64,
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

/// Mounts a fresh 64 MiB filesystem holding one empty file.
fn mounted() -> (Device, Ext4FileSystem, InodeNumber) {
    let device = SparseDevice {
        blocks: BTreeMap::new(),
        total_blocks: 16 * 1024,
        seconds: Cell::new(1_700_000_000),
    };
    let mut dev = Jbd2Dev::initial_jbd2dev(0, device, true);
    mkfs(&mut dev).expect("mkfs");
    let mut fs = Ext4FileSystem::mount(&mut dev).expect("mount");
    mkfile(&mut dev, &mut fs, "/f", None, None).expect("mkfile");
    let file = dir::get_inode_with_num(&mut fs, &mut dev, "/f")
        .expect("lookup")
        .expect("present")
        .0;
    (dev, fs, file)
}

fn size(dev: &mut Device, fs: &mut Ext4FileSystem, file: InodeNumber) -> u64 {
    fs.get_inode_by_num(dev, file).unwrap().size()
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
fn the_last_logical_block_an_extent_maps_can_be_reserved() {
    let (mut dev, mut fs, file) = mounted();
    let free = fs.superblock.free_blocks_count();
    reserve(&mut dev, &mut fs, file, LAST_LOGICAL, 1).expect("the block fits one extent");
    // One data block, and its extent fits in the inode.
    assert_eq!(fs.superblock.free_blocks_count(), free - 1);
    assert_eq!(size(&mut dev, &mut fs, file), (LAST_LOGICAL + 1) * BLOCK);
}

#[test]
fn a_range_past_the_last_logical_block_reserves_nothing() {
    for blocks in [2, 3] {
        let (mut dev, mut fs, file) = mounted();
        let free = fs.superblock.free_blocks_count();
        let error = reserve(&mut dev, &mut fs, file, LAST_LOGICAL, blocks)
            .expect_err("no extent maps block 2^32 - 1");
        assert_eq!(error.kind(), Ext4ErrorKind::FileTooLarge, "{blocks} blocks");
        assert_eq!(size(&mut dev, &mut fs, file), 0);
        assert_eq!(fs.superblock.free_blocks_count(), free);
    }
}

#[test]
fn the_last_logical_block_an_extent_maps_can_be_written() {
    let (mut dev, mut fs, file) = mounted();
    let offset = LAST_LOGICAL * BLOCK;
    write_file(&mut dev, &mut fs, "/f", offset, b"x").expect("write");
    assert_eq!(size(&mut dev, &mut fs, file), offset + 1);
}

#[test]
fn a_write_past_the_last_logical_block_an_extent_maps_is_refused() {
    for block in [LAST_LOGICAL + 1, LAST_LOGICAL + 2] {
        let (mut dev, mut fs, file) = mounted();
        write_file(&mut dev, &mut fs, "/f", 0, &[7; BLOCK_SIZE]).expect("write");
        let error = write_file(&mut dev, &mut fs, "/f", block * BLOCK, b"x")
            .expect_err("no extent maps the block");
        assert_eq!(error.kind(), Ext4ErrorKind::FileTooLarge, "block {block}");
        assert_eq!(size(&mut dev, &mut fs, file), BLOCK);
        let contents = read_file(&mut dev, &mut fs, "/f", BLOCK_SIZE).expect("read");
        assert!(contents == [7; BLOCK_SIZE]);
    }
}
