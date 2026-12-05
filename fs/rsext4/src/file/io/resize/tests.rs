//! Tests for resize and the orphan list it keeps.
//!
//! The filesystem has 1 KiB blocks in four allocation groups.

use alloc::vec::Vec;

use super::*;
use crate::{
    Clock, DeviceCapabilities, DeviceGeometry, Ext4Timestamp, MkfsOptions, SectorId,
    mkfs_with_options,
};

mod orphan_walk;

const BLOCK: usize = 1024;
const BLOCKS: usize = 30000;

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

struct Mount {
    dev: Jbd2Dev<MemoryDevice>,
    fs: Ext4FileSystem,
}

fn mount() -> Mount {
    let mut dev = Jbd2Dev::initial_jbd2dev(
        0,
        MemoryDevice {
            bytes: alloc::vec![0; BLOCKS * BLOCK],
        },
        true,
    );
    dev.set_filesystem_block_size(BLOCK).expect("block size");
    mkfs_with_options(
        &mut dev,
        MkfsOptions {
            block_size: BLOCK as u32,
            ..MkfsOptions::default()
        },
    )
    .expect("mkfs");
    let fs = Ext4FileSystem::mount(&mut dev).expect("mount");
    Mount { dev, fs }
}

impl Mount {
    fn number(&mut self, path: &str) -> InodeNumber {
        crate::dir::get_inode_with_num(&mut self.fs, &mut self.dev, path)
            .expect("lookup")
            .expect("exists")
            .0
    }

    /// Creates an empty regular file, mapped by extents or by legacy pointers.
    fn file(&mut self, path: &str, legacy: bool) -> InodeNumber {
        crate::file::mkfile(&mut self.dev, &mut self.fs, path, None, None).expect("mkfile");
        let number = self.number(path);
        if legacy {
            self.fs
                .modify_inode(&mut self.dev, number, |inode| {
                    inode.i_flags &= !Ext4Inode::EXT4_EXTENTS_FL;
                    inode.i_block = [0; 15];
                })
                .expect("legacy inode");
        }
        number
    }

    fn inode(&mut self, number: InodeNumber) -> Ext4Inode {
        self.fs
            .get_inode_by_num(&mut self.dev, number)
            .expect("inode")
    }

    fn orphaned(&mut self, number: InodeNumber) -> bool {
        self.fs
            .orphan_contains(&mut self.dev, number)
            .expect("orphan chain")
    }
}
