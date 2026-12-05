//! Tests of the journal credits a create, symlink, mkdir or link reserves,
//! and of creates whose initial data needs more than one transaction.

use alloc::{format, vec::Vec};

use super::*;
use crate::{
    BLOCK_SIZE, DeviceCapabilities, DeviceGeometry, Ext4Timestamp, SectorId,
    dir::get_inode_with_num, file::read_file, mkdir, runtime::Clock,
};

mod budget;
mod staged;
