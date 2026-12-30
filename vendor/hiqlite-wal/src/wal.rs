use crate::error::Error;
use crate::reader::LogReadMemo;
use crate::utils::{bin_to_u32, bin_to_u64, crc, u32_to_bin, u64_to_bin};
use memmap2::{Mmap, MmapMut, MmapOptions};
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{env, fs};
use tracing::{debug, info, warn};

static MAGIC_NO_WAL: &[u8] = b"HQL_WAL";
static MIN_WAL_SIZE: u32 = 8 * 1024;
static NEXT_WAL_INCARNATION: AtomicU64 = AtomicU64::new(1);

#[inline]
fn next_wal_incarnation() -> u64 {
    // An explicit compare-exchange loop rather than `fetch_update` (deprecated
    // from Rust 1.99) or `try_update` (stable only from 1.95): this crate
    // declares rust-version 1.88, and row 3 is meant to go upstream as is.
    let mut incarnation = NEXT_WAL_INCARNATION.load(Ordering::Relaxed);
    loop {
        let next = incarnation
            .checked_add(1)
            .expect("process-local WAL incarnation space exhausted");
        match NEXT_WAL_INCARNATION.compare_exchange_weak(
            incarnation,
            next,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(previous) => return previous,
            Err(current) => incarnation = current,
        }
    }
}

#[derive(Debug)]
pub struct WalRecord<'a> {
    log_id: u64,
    crc: &'a [u8],
    data: &'a [u8],
    len: u32,
}

impl WalRecord<'_> {
    #[inline]
    fn len(&self) -> u32 {
        self.len
    }
}

#[derive(Debug)]
pub struct WalFile {
    incarnation: u64,
    pub version: u8,
    pub wal_no: u64,
    pub path: String,
    pub id_from: u64,
    pub id_until: u64,
    pub data_start: Option<u32>,
    pub data_end: Option<u32>,
    len_max: u32,
    mmap: Option<Mmap>,
    mmap_mut: Option<MmapMut>,
}

impl Drop for WalFile {
    fn drop(&mut self) {
        if self.mmap_mut.is_some() {
            let mut buf = Vec::with_capacity(32);
            self.update_header(&mut buf).unwrap();
            self.flush().unwrap();
        }
    }
}

impl WalFile {
    #[cfg(unix)]
    fn same_stage_identity(before: &fs::Metadata, after: &fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        before.is_file()
            && after.is_file()
            && (
                before.dev(),
                before.ino(),
                before.uid(),
                before.nlink(),
                before.len(),
                before.mode(),
            ) == (
                after.dev(),
                after.ino(),
                after.uid(),
                after.nlink(),
                after.len(),
                after.mode(),
            )
    }

    /// Does NOT check the file header's integrity. This is done inside a `WalFileSet`.
    ///
    /// Iterates over the complete data and makes sure, that the expected start and end log IDs
    /// match the existing data set, as well as that any data after the last expected ID is null.
    /// Basically, it makes sure that the information written inside the header matches the actual
    /// data.
    ///
    /// This check can be quite expensive and only needs to be done for the last existing file in a
    /// `WalFileSet`. If the last one is fine, the ones before can only be as well because of their
    /// immutability. CRC checks are done when reading a single log each time anyway.
    ///
    /// If unexpected `WalRecord`s are found and they are valid, the header will be "repaired".
    ///
    /// Note: `self` must have an active `mmap_mut` to be able to execute this check properly.
    #[tracing::instrument(skip_all)]
    fn check_repair_data_integrity(&mut self, buf: &mut Vec<u8>) -> Result<(), Error> {
        debug_assert!(buf.is_empty());
        debug_assert!(self.mmap_mut.is_some());
        debug_assert!(self.id_from <= self.id_until);
        debug_assert_eq!(self.data_start.is_some(), self.data_end.is_some());

        info!(
            "Starting detailed WalFile integrity check for {}",
            self.path
        );

        // This check is done in 2 phases:
        // 1. Iterate over all logs and make sure start and end are correct and valid
        // 2. After reaching the end, make sure everything afterward is null and there are no
        //    orphaned logs that might be missing in the header information.

        let mut offset = self.offset_logs() as u32 + 1;
        let mut id_before: Option<u64> = None;

        if let Some(start) = self.data_start {
            offset = start;
            let data_end = self.data_end.unwrap();

            loop {
                let record = self.read_record(offset)?;

                if let Some(id_before) = id_before
                    && record.log_id != id_before + 1
                {
                    return Err(Error::Integrity(
                        format!(
                            "WAL record incorrect ordering, missing Log ID {}",
                            id_before + 1
                        )
                        .into(),
                    ));
                }
                if record.crc != crc!(record.data) || record.data.is_empty() {
                    #[cfg(feature = "auto-heal")]
                    {
                        // If we get here, we want to update the header in a way that all logs
                        // beginning with this one are considered lost and should therefore be
                        // re-synced from another cluster member. This will only work, if
                        // `auto-heal` is enabled for the main `hiqlite` crate as well.

                        match id_before {
                            Some(id) => {
                                warn!(
                                    "Bad CRC CHKSUM for WAL ID {}. Trying automatic healing. \
                                    Rolling back latest log ID to {}.",
                                    record.log_id, id
                                );
                                self.id_until = id;
                                // `data_end` is inclusive
                                self.data_end = Some(offset - 1);
                            }
                            None => {
                                warn!(
                                    "Bad CRC CHKSUM for WAL ID {}. Trying automatic healing. \
                                    The first ID in this log is bad - resetting data block.",
                                    record.log_id
                                );
                                self.data_start = None;
                                self.data_end = None;
                                self.id_until = self.id_from;
                            }
                        };

                        // We don't need to do anything with the already existing data from now on.
                        // It will be automatically overwritten by `data_end` index with upcoming
                        // log appends.
                        // The only thing we want to do, just to be safe, is to overwrite the
                        // 8 byte log id, so this check never needs to be done again, as we would
                        // get NULL for the whole record in that case.
                        let mmap = self.mmap_mut.as_mut().unwrap();
                        u64_to_bin(0, buf)?;
                        let idx = offset as usize;
                        (&mut mmap[idx..idx + 8]).write_all(buf)?;

                        return Ok(());
                    }

                    #[cfg(not(feature = "auto-heal"))]
                    return Err(Error::Integrity("Invalid CRC for WAL Record".into()));
                }
                id_before = Some(record.log_id);

                // add 1 because the `len` is inclusive and points at the last byte of data
                offset += record.len() + 1;
                if offset > data_end || record.log_id == self.id_until {
                    debug!("Reached data_end in data integrity check");
                    break;
                }
            }
        }

        // At this point, the `offset` should point to only NULL data.
        // If this is not the case, it means there is a mismatch in the actual data in the file
        // and the saved `id_until` / `data_end` information in the header. This could only happen
        // during a force-killed application or similar situation.
        let mut recovered = 0;
        loop {
            if offset >= self.len_max + 8 + 4 + 4 {
                debug!("Reached the end of the WAL file");
                break;
            }

            // This will fail if only null data is read and the `data_len` is 0
            if let Ok(record) = self.read_record(offset) {
                if record.log_id > 0 {
                    // We found unexpected data. In case of any errors, we will ignore this
                    // unexpected data and let the next append logs action overwrite it.

                    if let Some(id_before) = id_before
                        && record.log_id != id_before + 1
                    {
                        warn!(
                            "Mismatch in Log ID in unexpected data for Log ID {} after already \
                                recovered {} logs - ignoring entry\nexpected Log ID: {} / found: {}\
                                \nread offset: {}\n{:?}",
                            record.log_id,
                            recovered,
                            id_before + 1,
                            record.log_id,
                            offset,
                            record
                        );
                        break;
                    }
                    id_before = Some(record.log_id);

                    if record.crc != crc!(record.data) {
                        warn!(
                            "Mismatch in CRC in unexpected data section after already recovered {} \
                            logs - ignoring entry with log id: {}, expected crc: {:?}, \
                            actual crc: {:?} - \nread offset: {} / {:?}",
                            recovered,
                            record.log_id,
                            record.crc,
                            crc!(record.data),
                            offset,
                            self
                        );
                        break;
                    }

                    warn!(
                        "Found unexpected, valid WAL record with Log ID {}",
                        record.log_id
                    );

                    let record_len = record.len();
                    self.id_until = record.log_id;
                    if self.data_start.is_none() {
                        self.data_start = Some(offset);
                    }
                    self.data_end = Some(offset + record_len);
                    buf.clear();
                    self.update_header(buf)?;
                    recovered += 1;

                    // `record_len` is inclusive
                    offset += record_len + 1;
                    if offset >= self.len_max {
                        debug!("Reached end of file in unexpected data section");
                        break;
                    }
                } else {
                    info!("No unexpected additional WAL records found");
                    break;
                }
            } else {
                info!("No unexpected additional data found in {}", self.path);
                break;
            }
        }

        if recovered > 0 {
            info!(
                "Successfully recovered {} orphaned WAL file records: {:?}",
                recovered, self
            );
        }

        Ok(())
    }

    #[inline]
    pub fn has_space(&self, data_len: u32) -> bool {
        // wal entries will have:
        // - 1 byte offset -> `data_end` is inclusive
        // - 8 byte id
        // - 4 byte crc
        // - 4 byte data length
        // - variable length data
        self.len_max
            > self.data_end.unwrap_or_else(|| self.offset_logs() as u32) + 1 + 8 + 4 + 4 + data_len
    }

    #[inline]
    pub fn space_left(&self) -> u32 {
        self.len_max - self.data_end.unwrap_or_else(|| self.offset_logs() as u32)
    }

    /// Expects to have enough space left -> check MUST be done upfront
    #[tracing::instrument(level = "debug", skip_all)]
    #[inline]
    pub fn append_log(&mut self, id: u64, data: &[u8], buf: &mut Vec<u8>) -> Result<(), Error> {
        debug_assert!(buf.is_empty());
        debug_assert!(self.mmap_mut.is_some());
        debug_assert!(data.len() <= u32::MAX as usize);
        debug_assert!(self.has_space(data.len() as u32));
        debug_assert_eq!(self.data_start.is_some(), self.data_end.is_some());

        let (start, update_header) = if self.data_start.is_none() {
            self.id_from = id;
            let start = self.offset_logs();
            self.data_start = Some(start as u32);
            (start, true)
        } else {
            (self.data_end.unwrap() as usize + 1, false)
        };

        // TODO this can panic if the cluster is overwhelmed -> why?
        //  Saw this for very huge transactional inserts. Maybe when the queries are too big
        //  to fit inside the WAL? We could also test with a simple `File` handle for the writer
        //  and only mmap the readers. This would get rid of the size limit when it overflows, and
        //  it would only grow the file to a size bigger than expected instead of maybe panicking.
        let mmap = self.mmap_mut.as_mut().unwrap();

        let crc = crc!(&data);
        (&mut mmap[start + 8..start + 8 + 8]).write_all(crc.as_slice())?;

        let len = data.len() as u32;
        u32_to_bin(len, buf)?;
        (&mut mmap[start + 8 + 4..start + 8 + 4 + 4]).write_all(buf)?;

        (&mut mmap[start + 8 + 4 + 4..]).write_all(data)?;

        // Note: We write the id last on purpose and only after the complete data section has been
        // written. This makes automatic integrity checks / repairs after a crash less likely to
        // output false positive warning logs, since it uses a non-Null log ID as an indicator
        // for possibly existing, orphaned data.
        buf.clear();
        u64_to_bin(id, buf)?;
        (&mut mmap[start..start + 8]).write_all(buf)?;

        self.id_until = id;
        self.data_end = Some((start + 8 + 4 + 4 + data.len()) as u32);

        debug_assert!(self.data_start.is_some());
        debug_assert!(self.data_end.is_some());
        debug_assert!(self.data_end.unwrap() <= self.len_max);

        if update_header {
            buf.clear();
            self.update_header(buf)?;
        }

        Ok(())
    }

    #[inline]
    pub fn clone_no_mmap(&self) -> Self {
        Self {
            incarnation: self.incarnation,
            version: self.version,
            wal_no: self.wal_no,
            path: self.path.clone(),
            id_from: self.id_from,
            id_until: self.id_until,
            data_start: self.data_start,
            data_end: self.data_end,
            len_max: self.len_max,
            mmap: None,
            mmap_mut: None,
        }
    }

    #[inline]
    pub fn clone_from_no_mmap(&mut self, other: &Self) {
        assert_eq!(
            self.path, other.path,
            "WAL path changed within one incarnation"
        );
        assert_eq!(
            self.incarnation, other.incarnation,
            "WAL incarnation changed on the append-only refresh path"
        );
        self.id_from = other.id_from;
        self.id_until = other.id_until;
        self.data_start = other.data_start;
        self.data_end = other.data_end;
    }

    #[inline]
    fn renew_incarnation(&mut self) {
        self.incarnation = next_wal_incarnation();
    }

    /// Reads the logs into the given buffer. Returns `Ok(offset)` of the first log.
    #[tracing::instrument(level = "debug", skip_all)]
    #[inline]
    pub fn read_logs(
        &self,
        id_from: u64,
        id_until: u64,
        memo: &mut Option<LogReadMemo>,
        buf: &mut Vec<(u64, Vec<u8>)>,
    ) -> Result<u32, Error> {
        self.read_logs_limited(id_from, id_until, usize::MAX, memo, buf)
    }

    /// Plurx patch 8: [`Self::read_logs`], ending early with the record that
    /// brings the buffer to `max_bytes`. The first record is always read, so
    /// a caller can continue behind the last one it got.
    pub fn read_logs_limited(
        &self,
        id_from: u64,
        mut id_until: u64,
        max_bytes: usize,
        memo: &mut Option<LogReadMemo>,
        buf: &mut Vec<(u64, Vec<u8>)>,
    ) -> Result<u32, Error> {
        debug_assert!(buf.is_empty());
        debug_assert!(id_until >= id_from);
        debug_assert!(self.data_start.is_some());
        debug_assert!(self.data_end.is_some());

        if self.id_from > id_from {
            return Err(Error::Generic(
                format!(
                    "`id_from` is below threshold - id_from: {id_from} / self.id_from: {}",
                    self.id_from
                )
                .into(),
            ));
        }
        if self.id_until < id_until {
            return Err(Error::Generic("`id_until` is above threshold".into()));
        }
        if id_until < id_from {
            return Err(Error::Generic(
                "`id_until` cannot be smaller than `id_from`".into(),
            ));
        }

        let data_start = self.data_start.unwrap();
        let data_end = self.data_end.unwrap();
        let mut idx = data_start;
        let mut offset = 0;
        let mut expected_log_id = id_from;

        if let Some(memo) = memo
            && memo.wal_incarnation == self.incarnation
            && memo.last_wal_no == self.wal_no
            // Purging every retained entry deletes the last WAL and creates a
            // fresh file numbered one. A reader memo from the deleted file is
            // an ABA match on `wal_no`, but its byte offset belongs to the old
            // generation. Advancing `id_from` during an in-place front purge
            // has the same shape. A memo below the current logical boundary
            // must therefore be discarded before its offset is reused.
            && memo.last_log_id >= self.id_from
            && memo.last_log_id < id_from
            && memo.data_end >= data_start
            && memo.data_end < data_end
        {
            // we can use the memoized last log as our start position
            // `data_end` is inclusive
            idx = memo
                .data_end
                .checked_add(1)
                .ok_or_else(|| Error::Integrity("LogReadMemo byte offset overflow".into()))?;
            debug!("LogReadMemo match, shifting start idx to: {}", idx);
        }
        let mut next_memo = None;
        let mut read_bytes = 0_usize;
        loop {
            let record = self.read_record(idx)?;
            let record_end = idx.checked_add(record.len()).ok_or_else(|| {
                Error::Integrity(format!("WAL record end overflow at byte {idx}\n{self:?}").into())
            })?;

            if record.log_id == id_from {
                offset = idx;
            }
            if record.log_id >= id_from {
                if record.log_id <= id_until {
                    if record.log_id != expected_log_id {
                        return Err(Error::Integrity(
                            format!(
                                "WAL metadata claims range {id_from}..={id_until}, but expected log {expected_log_id} and found {}\n{self:?}",
                                record.log_id
                            )
                            .into(),
                        ));
                    }
                    if record_end > data_end {
                        return Err(Error::Integrity(
                            format!(
                                "WAL record {} ends beyond declared data_end {}\n{self:?}",
                                record.log_id, data_end
                            )
                            .into(),
                        ));
                    }
                    if record.crc != crc!(record.data) {
                        return Err(Error::Integrity("Invalid CRC for WAL Record".into()));
                    }
                    buf.push((record.log_id, record.data.to_vec()));
                    read_bytes = read_bytes.saturating_add(record.data.len());
                    if read_bytes >= max_bytes {
                        id_until = record.log_id;
                    }
                    if expected_log_id < id_until {
                        expected_log_id = expected_log_id.checked_add(1).ok_or_else(|| {
                            Error::Integrity("expected WAL log id overflow".into())
                        })?;
                    }
                } else {
                    break;
                }
            }
            if record.log_id >= id_until {
                match self.version {
                    1 => {
                        next_memo = Some(LogReadMemo {
                            wal_incarnation: self.incarnation,
                            last_wal_no: self.wal_no,
                            last_log_id: record.log_id,
                            data_end: record_end,
                        });
                    }
                    _ => unreachable!(),
                }
                break;
            }

            // add 1 because the `len` is inclusive and points at the last byte of data
            idx = record_end.checked_add(1).ok_or_else(|| {
                Error::Integrity(format!("WAL next-record offset overflow\n{self:?}").into())
            })?;
            if idx > data_end {
                return Err(Error::Integrity(
                    format!(
                        "WAL metadata claims logs through {id_until}, but data ends after log {}\n{self:?}",
                        record.log_id
                    )
                    .into(),
                ));
            }
        }

        let expected = id_until
            .checked_sub(id_from)
            .and_then(|count| count.checked_add(1))
            .ok_or_else(|| Error::Integrity("requested WAL range length overflow".into()))?;
        if expected != buf.len() as u64 {
            return Err(Error::Integrity(
                format!(
                    "WAL metadata claims range {id_from}..={id_until}, but only {} records were readable\n{self:?}",
                    buf.len()
                )
                .into(),
            ));
        }

        *memo = next_memo;

        Ok(offset)
    }

    /// Reads and bounds-checks a record at the given byte offset.
    #[inline(always)]
    fn read_record(&self, offset: u32) -> Result<WalRecord<'_>, Error> {
        // id, crc, length
        let head_end = offset.checked_add(8 + 4 + 4).ok_or_else(|| {
            Error::Integrity(format!("WAL record header offset overflow\n{self:?}").into())
        })?;
        let head = self.read_bytes(offset, head_end)?;

        let log_id = bin_to_u64(&head[..8])?;
        let crc = &head[8..12];

        let data_from = head_end;
        let data_len = bin_to_u32(&head[12..16])?;
        if data_len == 0 {
            return Err(Error::Integrity(
                format!("Attempt to read non-existent data of length 0\n{self:?}").into(),
            ));
        }
        let data_until = data_from.checked_add(data_len).ok_or_else(|| {
            Error::Integrity(format!("WAL record data offset overflow\n{self:?}").into())
        })?;
        let len = (8_u32 + 4 + 4).checked_add(data_len).ok_or_else(|| {
            Error::Integrity(format!("WAL record length overflow\n{self:?}").into())
        })?;
        let data = self.read_bytes(data_from, data_until)?;

        Ok(WalRecord {
            log_id,
            crc,
            data,
            len,
        })
    }

    /// Returns one checked byte range from the active mapping.
    #[inline(always)]
    fn read_bytes(&self, from: u32, until: u32) -> Result<&[u8], Error> {
        if from >= until {
            return Err(Error::Integrity(
                format!("invalid WAL byte range {from}..{until}\n{self:?}").into(),
            ));
        }
        let range = from as usize..until as usize;
        if let Some(mmap) = &self.mmap {
            mmap.get(range).ok_or_else(|| {
                Error::Integrity(
                    format!("WAL byte range {from}..{until} is outside the mmap\n{self:?}").into(),
                )
            })
        } else if let Some(mmap) = &self.mmap_mut {
            mmap.get(range).ok_or_else(|| {
                Error::Integrity(
                    format!("WAL byte range {from}..{until} is outside the mmap\n{self:?}").into(),
                )
            })
        } else {
            Err(Error::Generic("No mmap exists".into()))
        }
    }

    #[inline]
    pub fn flush(&mut self) -> Result<(), Error> {
        debug_assert!(self.mmap_mut.is_some());
        self.mmap_mut.as_mut().unwrap().flush()?;
        Ok(())
    }

    #[inline]
    pub fn flush_async(&mut self) -> Result<(), Error> {
        debug_assert!(self.mmap_mut.is_some());
        self.mmap_mut.as_mut().unwrap().flush_async()?;
        Ok(())
    }

    #[inline]
    pub fn update_header(&mut self, buf: &mut Vec<u8>) -> Result<(), Error> {
        debug_assert!(self.mmap_mut.is_some());
        debug_assert!(buf.is_empty());

        self.build_header(buf)?;
        let mmap = self.mmap_mut.as_mut().unwrap();
        (&mut mmap[..buf.len()]).write_all(buf)?;

        Ok(())
    }

    #[inline]
    pub fn mmap(&mut self) -> Result<(), Error> {
        if self.mmap.is_some() {
            return Ok(());
        }

        let file = OpenOptions::new()
            .read(true)
            .write(false)
            // the file should already exist at this point
            .create(false)
            .open(&self.path)?;

        let mmap = unsafe { MmapOptions::new().populate().map(&file)? };

        #[cfg(unix)]
        mmap.advise(memmap2::Advice::Sequential)?;

        self.mmap = Some(mmap);

        Ok(())
    }

    #[inline]
    pub fn mmap_drop(&mut self) {
        self.mmap = None;
    }

    #[inline]
    pub fn mmap_mut(&mut self) -> Result<(), Error> {
        if self.mmap_mut.is_some() {
            return Ok(());
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            // the file should already exist at this point
            .create(false)
            .open(&self.path)?;

        let mmap = unsafe { MmapOptions::new().populate().map_mut(&file)? };

        #[cfg(unix)]
        mmap.advise(memmap2::Advice::Sequential)?;

        self.mmap_mut = Some(mmap);

        Ok(())
    }

    /// A sealed suffix is published as a new inode, never by shrinking a mapped inode.
    /// The caller holds the exclusive layout guard. Old private reader mappings may still
    /// exist between requests, so this replacement is deliberately Unix-only.
    #[cfg(unix)]
    fn reclaim_sealed_prefix(
        &mut self,
        before_publish: impl FnOnce() -> Result<(), Error>,
        after_publish: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let Some(start) = self.data_start else {
            return Ok(());
        };
        let end = self
            .data_end
            .ok_or_else(|| Error::Integrity("missing WAL end".into()))?;
        let header_len = self.offset_logs() as u32;
        if start <= header_len {
            return Ok(());
        }
        let mut offset = start;
        for id in self.id_from..=self.id_until {
            let record = self.read_record(offset)?;
            if record.log_id != id || record.crc != crc!(record.data) {
                return Err(Error::Integrity("invalid retained WAL suffix".into()));
            }
            offset = offset
                .checked_add(record.len() + 1)
                .ok_or_else(|| Error::Integrity("retained WAL offset overflow".into()))?;
        }
        if offset.checked_sub(1) != Some(end) {
            return Err(Error::Integrity("retained WAL end mismatch".into()));
        }
        // Own the bounded suffix before taking the publication's mutable borrow.
        let suffix = self.read_bytes(start, offset)?.to_vec();
        let mut replacement = self.clone_no_mmap();
        replacement.data_start = Some(header_len);
        replacement.data_end = Some(header_len + end - start);
        replacement.len_max = header_len + offset - start;
        replacement.renew_incarnation();
        let mut header = Vec::with_capacity(header_len as usize);
        replacement.build_header(&mut header)?;
        let directory = self
            .path
            .rsplit_once('/')
            .ok_or(Error::InvalidPath("WAL parent"))?
            .0
            .to_owned();
        // One fixed, non-WAL stage bounds crash residue to one file for the entire set.
        // Recovery validates canonical files and exact stage ownership before removing
        // an interrupted stage. Only the stage created by this call is cleaned here.
        let stage_path = format!("{directory}/.sealed-front-reclaim.stage");
        let canonical = fs::symlink_metadata(&self.path)?;
        if !canonical.is_file() || canonical.nlink() != 1 {
            return Err(Error::Integrity(
                "unowned canonical WAL replacement target".into(),
            ));
        }
        // Apply the canonical restriction at creation, before any retained payload.
        // Restore exact permissions before writing if the current umask is narrower.
        let mut stage = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(canonical.mode() & 0o7777)
            .open(&stage_path)?;
        let mut published = false;
        let result = (|| {
            stage.set_permissions(canonical.permissions())?;
            stage.write_all(&header)?;
            stage.write_all(&suffix)?;
            stage.sync_all()?;
            before_publish()?;
            if !Self::same_stage_identity(&stage.metadata()?, &fs::symlink_metadata(&stage_path)?) {
                return Err(Error::Integrity(
                    "created WAL stage changed before publication".into(),
                ));
            }
            fs::rename(&stage_path, &self.path)?;
            published = true;
            // Publication is irreversible. Install its exact descriptor before any
            // subsequent fallible operation, including the directory durability fence.
            self.mmap = None;
            self.mmap_mut = None;
            *self = replacement;
            after_publish()?;
            File::open(&directory)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() && !published {
            // Do not unlink a replacement entry, including one created after rename.
            match fs::symlink_metadata(&stage_path) {
                Ok(path) => {
                    if !Self::same_stage_identity(&stage.metadata()?, &path) {
                        return Err(Error::Integrity(
                            "created WAL stage identity lost during cleanup".into(),
                        ));
                    }
                    fs::remove_file(&stage_path)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        drop(stage);
        result
    }

    /// A compact sealed file can become the append target after truncation or restart.
    /// Growing is safe for old mappings; renew identity so readers acquire its new extent.
    fn restore_active_capacity(&mut self, wal_size: u32) -> Result<(), Error> {
        self.restore_active_capacity_with(wal_size, || Ok(()))
    }

    fn restore_active_capacity_with(
        &mut self,
        wal_size: u32,
        after_unmap: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.len_max >= wal_size {
            return Ok(());
        }
        if self.mmap_mut.is_some() {
            let mut header = Vec::with_capacity(32);
            self.update_header(&mut header)?;
            self.flush()?;
        }
        let mut file = OpenOptions::new().read(true).write(true).open(&self.path)?;
        let mut header = Vec::with_capacity(32);
        self.build_header(&mut header)?;
        file.write_all(&header)?;
        self.mmap = None;
        self.mmap_mut = None;
        after_unmap()?;
        file.set_len(u64::from(wal_size))?;
        self.len_max = wal_size;
        self.renew_incarnation();
        file.sync_all()?;
        self.mmap_mut()?;
        Ok(())
    }

    #[inline]
    pub fn new(
        wal_no: u64,
        base_path: &str,
        id_from: u64,
        id_until: u64,
        wal_size: u32,
    ) -> Result<Self, Error> {
        debug_assert!(!base_path.is_empty());
        debug_assert!(id_from <= id_until);
        debug_assert!(wal_size >= MIN_WAL_SIZE);
        if wal_size < MIN_WAL_SIZE {
            return Err(Error::Generic(
                format!("min allowed `wal_size` is {MIN_WAL_SIZE}").into(),
            ));
        }

        let path = Self::build_full_path(base_path, wal_no);

        Ok(Self {
            incarnation: next_wal_incarnation(),
            wal_no,
            path,
            version: 1,
            id_from,
            id_until,
            data_start: None,
            data_end: None,
            len_max: wal_size,
            mmap: None,
            mmap_mut: None,
        })
    }

    #[inline]
    #[tracing::instrument(skip_all)]
    pub fn create_file(&mut self, buf: &mut Vec<u8>) -> Result<(), Error> {
        debug_assert!(buf.is_empty());

        let file = File::create_new(&self.path)?;
        file.set_len(self.len_max as u64)?;

        self.build_header(buf)?;

        let mut mmap = unsafe { MmapOptions::new().map_mut(&file)? };
        (&mut mmap[..buf.len()]).write_all(buf)?;
        mmap.flush_async()?;

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    #[inline]
    pub fn read_from_file(path_full: String) -> Result<Self, Error> {
        let Some((_, fname)) = path_full.rsplit_once('/') else {
            return Err(Error::InvalidPath("Invalid file path"));
        };
        let Some((num, ending)) = fname.split_once('.') else {
            return Err(Error::InvalidPath("Invalid file path"));
        };

        if ending != "wal" {
            return Err(Error::InvalidFileName);
        }
        let wal_no = num.parse::<u64>()?;

        let mut buf = vec![0; 32];
        let mut file = File::open(&path_full)?;
        // The current file size will be the max size, because new WALs will be initialized with
        // all 0s during creation.
        let len_max = file.metadata()?.len();
        debug_assert!(len_max < u32::MAX as u64);

        file.read_exact(&mut buf)?;

        if buf[..7].iter().as_slice() != MAGIC_NO_WAL {
            return Err(Error::FileCorrupted("Invalid WAL file magic number".into()));
        }
        if buf[7..8] != [1u8] {
            return Err(Error::FileCorrupted("Invalid WAL file version".into()));
        }
        let id_from = bin_to_u64(&buf[8..16])?;
        let id_until = bin_to_u64(&buf[16..24])?;

        let data_start = bin_to_u32(&buf[24..28])?;
        let data_end = bin_to_u32(&buf[28..32])?;

        Ok(Self {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no,
            path: path_full,
            id_from,
            id_until,
            data_start: if data_start == 0 {
                None
            } else {
                Some(data_start)
            },
            data_end: if data_end == 0 { None } else { Some(data_end) },
            len_max: len_max as u32,
            mmap: None,
            mmap_mut: None,
        })
    }

    #[inline]
    fn build_header(&self, buf: &mut Vec<u8>) -> Result<(), Error> {
        debug_assert!(buf.is_empty());

        buf.extend_from_slice(MAGIC_NO_WAL);
        match self.version {
            1 => {
                buf.push(self.version);
                u64_to_bin(self.id_from, buf)?;
                u64_to_bin(self.id_until, buf)?;
                u32_to_bin(self.data_start.unwrap_or(0), buf)?;
                u32_to_bin(self.data_end.unwrap_or(0), buf)?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    #[inline]
    pub fn offset_logs(&self) -> usize {
        match self.version {
            // MAGIC NO, version, id_from, id_until, data_start, data_end
            1 => 7 + 1 + 8 + 8 + 4 + 4,
            _ => unreachable!(),
        }
    }

    #[inline]
    fn build_full_path(base_path: &str, wal_no: u64) -> String {
        debug_assert!(!base_path.is_empty());

        let wal_no_str = wal_no.to_string();
        let zeros = "000000000000000";
        debug_assert_eq!(zeros.len(), 15);
        let path = format!(
            "{}/{}{}.wal",
            base_path,
            &zeros[..16 - wal_no_str.len()],
            wal_no_str
        );
        #[cfg(debug_assertions)]
        {
            let (base, name) = path.rsplit_once('/').unwrap();
            debug_assert_eq!(base, base_path);
            let name = name.strip_suffix(".wal").unwrap();
            debug_assert_eq!(name.len(), 16);
        }
        path
    }
}

#[derive(Debug)]
pub struct WalFileSet {
    pub active: Option<usize>,
    pub base_path: String,
    pub files: VecDeque<WalFile>,
}

impl WalFileSet {
    /// Called only during startup under the WAL owner lock or under the writer's
    /// exclusive layout guard, before changing any canonical pathname. A stage is
    /// disposable even if incomplete, but only after the complete canonical view,
    /// its namespace, owner and held inode have been checked. Unknown files refuse.
    #[cfg(unix)]
    pub(crate) fn cleanup_reclaim_stage(&self, wal_size: u32) -> Result<(), Error> {
        use std::os::unix::fs::MetadataExt;
        let path = format!("{}/.sealed-front-reclaim.stage", self.base_path);
        let before = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let directory = fs::symlink_metadata(&self.base_path)?;
        if !directory.is_dir()
            || !before.is_file()
            || before.nlink() != 1
            || before.uid() != directory.uid()
            || before.len() > u64::from(wal_size)
        {
            return Err(Error::Integrity(
                "unowned or unbounded WAL reclaim stage".into(),
            ));
        }
        let stage = File::open(&path)?;
        let held = stage.metadata()?;
        if !WalFile::same_stage_identity(&before, &held) {
            return Err(Error::Integrity(
                "WAL reclaim stage changed during open".into(),
            ));
        }
        if self.files.is_empty() {
            return Err(Error::Integrity(
                "cannot authenticate stage without canonical WAL".into(),
            ));
        }
        // `read` historically skips unreadable WAL headers. Never let that hide a
        // damaged canonical segment when deciding that a stage is disposable.
        let mut canonical_count = 0;
        for entry in fs::read_dir(&self.base_path)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(".wal"))
            {
                canonical_count += 1;
                let path = entry.path();
                if !self
                    .files
                    .iter()
                    .any(|file| std::path::Path::new(&file.path) == path.as_path())
                {
                    return Err(Error::Integrity(
                        "unknown canonical WAL during stage recovery".into(),
                    ));
                }
            }
        }
        if canonical_count != self.files.len() || self.files[0].data_start.is_none() {
            return Err(Error::Integrity(
                "incomplete canonical WAL view during stage recovery".into(),
            ));
        }
        let mut previous = None;
        for file in &self.files {
            let metadata = fs::symlink_metadata(&file.path)?;
            if !metadata.is_file() || metadata.nlink() != 1 || metadata.uid() != directory.uid() {
                return Err(Error::Integrity(
                    "unowned canonical WAL during stage recovery".into(),
                ));
            }
            let mut canonical = WalFile::read_from_file(file.path.clone())?;
            if canonical.id_from > canonical.id_until
                || canonical.data_start.is_some() != canonical.data_end.is_some()
            {
                return Err(Error::Integrity(
                    "invalid canonical WAL during stage recovery".into(),
                ));
            }
            if let Some((number, until)) = previous
                && (canonical.wal_no != number + 1
                    || (canonical.id_from != 0 && canonical.id_from != until + 1))
            {
                return Err(Error::Integrity(
                    "canonical WAL gap during stage recovery".into(),
                ));
            }
            previous = Some((canonical.wal_no, canonical.id_until));
            if let Some(mut offset) = canonical.data_start {
                if offset < canonical.offset_logs() as u32 {
                    return Err(Error::Integrity(
                        "canonical WAL header overlaps records".into(),
                    ));
                }
                canonical.mmap()?;
                for id in canonical.id_from..=canonical.id_until {
                    let record = canonical.read_record(offset)?;
                    if record.log_id != id || record.crc != crc!(record.data) {
                        return Err(Error::Integrity("canonical WAL CRC or ID mismatch".into()));
                    }
                    offset = offset
                        .checked_add(record.len() + 1)
                        .ok_or_else(|| Error::Integrity("canonical WAL offset overflow".into()))?;
                }
                if offset.checked_sub(1) != canonical.data_end || offset > canonical.len_max {
                    return Err(Error::Integrity("canonical WAL end mismatch".into()));
                }
            }
            File::open(&file.path)?.sync_all()?;
        }
        let after = fs::symlink_metadata(&path)?;
        if !WalFile::same_stage_identity(&held, &after) {
            return Err(Error::Integrity(
                "WAL reclaim stage changed before cleanup".into(),
            ));
        }
        fs::remove_file(&path)?;
        File::open(&self.base_path)?.sync_all()?;
        Ok(())
    }

    #[inline]
    pub fn active(&mut self) -> &mut WalFile {
        debug_assert!(self.active.is_some());
        debug_assert!(
            self.files.len() > self.active.unwrap(),
            "self.files.len(): {}, self.active: {}",
            self.files.len(),
            self.active.unwrap()
        );
        self.files.get_mut(self.active.unwrap()).unwrap()
    }

    pub(crate) fn writable_head_ready(&self, wal_size: u32) -> bool {
        self.active
            .and_then(|index| self.files.get(index))
            .is_some_and(|file| file.len_max >= wal_size && file.mmap_mut.is_some())
    }

    /// Adds a new `Header` at the end and creates a file for it.
    /// If `self.files` was empty before, `self.active` will be set to `0` and left untouched
    /// otherwise. If files existed already, `self.roll_over()` will handle `active` switching.
    #[tracing::instrument(level = "debug", skip_all)]
    #[inline]
    pub fn add_file(&mut self, wal_size: u32, buf: &mut Vec<u8>) -> Result<&WalFile, Error> {
        let wal_no = self.files.back().map(|w| w.wal_no + 1).unwrap_or(1);
        let mut wal = WalFile::new(wal_no, &self.base_path, 0, 0, wal_size)?;
        wal.create_file(buf)?;
        self.files.push_back(wal);

        if wal_no == 1 {
            self.active = Some(0);
        }

        Ok(self.files.back().unwrap())
    }

    /// Checks the integrity of the Headers and makes sure the order is strictly ascending and
    /// there are no missing log IDs.
    #[tracing::instrument(skip_all)]
    pub fn check_integrity(
        &mut self,
        buf: &mut Vec<u8>,
        wal_deep_integrity_check: bool,
    ) -> Result<(), Error> {
        if self.files.is_empty() {
            return Ok(());
        }

        let mut iter = self.files.iter();

        let first = iter.next().unwrap();
        let mut wal_no = first.wal_no;
        let mut until = first.id_until;
        if first.id_from > until {
            return Err(Error::FileCorrupted(
                "`id_from` cannot be greater than `id_until`".into(),
            ));
        }

        for wal in iter {
            if wal.data_end.unwrap_or(0) > wal.len_max {
                return Err(Error::Integrity(
                    "WAL data offset bigger than file size".into(),
                ));
            }

            if wal_no + 1 != wal.wal_no {
                return Err(Error::Integrity(
                    format!("Missing wal file no {}", wal_no + 1).into(),
                ));
            }
            // if there is already a new prepared header at the end, which is no in use yet,
            // it will have both ids set to 0 until first time use
            if wal.id_from == 0 && wal.id_until == 0 {
                break;
            }
            if wal.data_start.is_some() != wal.data_end.is_some() {
                return Err(Error::Integrity(
                    "Invalid `data_start` / `data_end` values for WAL with data".into(),
                ));
            }
            if let Some(data_start) = wal.data_start {
                debug_assert!(wal.data_end.is_some());
                let data_end = wal.data_end.unwrap();

                if data_start < wal.offset_logs() as u32 {
                    return Err(Error::Integrity(
                        "`data_start` cannot be smaller than header offset".into(),
                    ));
                }
                // head for record: id + crc + data_len
                if data_start == data_end || data_start + 8 + 4 + 4 > data_end {
                    return Err(Error::Integrity(
                        "`data_start` does not match `data_end` - data cannot fit".into(),
                    ));
                }
            }

            if until + 1 != wal.id_from {
                return Err(Error::Integrity(
                    format!("Missing logs between IDs {} and {}", until + 1, wal.id_from).into(),
                ));
            }

            wal_no = wal.wal_no;
            until = wal.id_until;
        }

        // We only need to do the way more expensive check if the startup is not clean, e.g.
        // when an existing `LockFile` has been ignored. This check is unnecessary after a
        // graceful shutdown.
        let check = env::var("HQL_CHECK_WAL_INTEGRITY")
            .as_deref()
            .unwrap_or("false")
            .parse::<bool>()
            .expect("Cannot parse HQL_CHECK_WAL_INTEGRITY as bool");
        if wal_deep_integrity_check || check {
            let active = self.active();
            if active.mmap_mut.is_none() {
                active.mmap_mut()?;
            }
            active.check_repair_data_integrity(buf)?;
        }

        Ok(())
    }

    /// Creates a clone of the `WalFileSet` without any active `mmap`s.
    #[inline]
    pub fn clone_no_map(&self) -> Self {
        let mut slf = Self {
            active: self.active,
            base_path: self.base_path.clone(),
            files: VecDeque::with_capacity(self.files.len()),
        };
        for file in &self.files {
            slf.files.push_back(file.clone_no_mmap());
        }
        slf
    }

    #[inline]
    pub fn refresh_from_no_mmap(&mut self, other: &WalFileSet) {
        let mut existing = HashMap::with_capacity(self.files.len());
        for file in std::mem::take(&mut self.files) {
            let identity = (file.wal_no, file.incarnation);
            assert!(
                existing.insert(identity, file).is_none(),
                "duplicate WAL identity in reader refresh"
            );
        }

        let mut refreshed = VecDeque::with_capacity(other.files.len());
        for update in &other.files {
            let identity = (update.wal_no, update.incarnation);
            if let Some(mut file) = existing.remove(&identity) {
                file.clone_from_no_mmap(update);
                refreshed.push_back(file);
            } else {
                refreshed.push_back(update.clone_no_mmap());
            }
        }

        self.files = refreshed;
        self.active = other.active;
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub fn read(base_path: String, wal_size: u32) -> Result<WalFileSet, Error> {
        let mut file_names = Vec::with_capacity(2);
        for entry in fs::read_dir(&base_path)? {
            let entry = entry?.file_name();
            let fname = entry.to_str().unwrap_or_default();
            if fname.ends_with(".wal") {
                file_names.push(fname.to_string());
            }
        }
        file_names.sort();

        let mut files = VecDeque::with_capacity(file_names.len());
        for name in file_names {
            let path_full = format!("{base_path}/{name}");
            if let Ok(wal) = WalFile::read_from_file(path_full) {
                files.push_back(wal);
            }
        }

        let active = if files.is_empty() {
            let mut wal = WalFile::new(1, &base_path, 0, 0, wal_size)?;
            let mut buf = Vec::with_capacity(28);
            wal.create_file(&mut buf)?;
            files.push_back(wal);
            0
        } else {
            files.len() - 1
        };

        let mut set = Self {
            active: Some(active),
            base_path,
            files,
        };
        set.active().restore_active_capacity(wal_size)?;
        Ok(set)
    }

    /// Rolls a new WAL file and "closes" the current one. Removes any memory-mapping and flushes
    /// the current file to disk. Creates a new WAL with `mmap_mut`
    #[tracing::instrument(level = "debug", skip_all)]
    #[inline]
    pub fn roll_over(&mut self, wal_size: u32, buf: &mut Vec<u8>) -> Result<(), Error> {
        debug_assert!(buf.is_empty());
        debug_assert!(!self.files.is_empty());

        debug_assert!(self.files.back().unwrap().mmap_mut.is_some());

        let last_id = {
            let active = self.active();
            active.update_header(buf)?;
            active.flush_async()?;
            active.mmap_mut = None;
            active.id_until
        };

        buf.clear();
        self.add_file(wal_size, buf)?;
        self.active = Some(self.files.len() - 1);

        let active = self.active();
        active.mmap_mut()?;
        active.id_from = last_id + 1;
        active.id_until = last_id + 1;

        // Purge can advance the only active file without shrinking its append
        // capacity. Once normal rollover seals it, reclaim that obsolete prefix
        // now rather than waiting for another snapshot/purge cycle.
        #[cfg(unix)]
        {
            let front = self.files.front().unwrap();
            if front
                .data_start
                .is_some_and(|start| start > front.offset_logs() as u32)
            {
                self.cleanup_reclaim_stage(wal_size)?;
                let front = self.files.front_mut().unwrap();
                front.mmap()?;
                front.reclaim_sealed_prefix(|| Ok(()), || Ok(()))?;
            }
        }

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    #[inline]
    pub fn shift_delete_logs(
        &mut self,
        id_from: u64,
        id_until: u64,
        wal_size: u32,
        buf: &mut Vec<u8>,
        buf_logs: &mut Vec<(u64, Vec<u8>)>,
    ) -> Result<(), Error> {
        debug_assert!(buf.is_empty());
        debug_assert!(buf_logs.is_empty());
        debug_assert!(!self.files.is_empty());

        #[cfg(unix)]
        self.cleanup_reclaim_stage(wal_size)?;

        let purge_front = Some(id_from) <= self.files.front().map(|f| f.id_from);
        let truncate_back = Some(id_until) >= self.files.back().map(|f| f.id_until);
        let mut memo: Option<LogReadMemo> = None;

        let shifted = (|| {
            if purge_front {
                while !self.files.is_empty() && self.files.front().unwrap().id_until < id_until {
                    fs::remove_file(&self.files.front().unwrap().path)?;
                    self.files.pop_front();
                }
                if self.files.is_empty() {
                    self.add_file(wal_size, buf)?;
                    self.files.front_mut().unwrap().mmap_mut()?;
                }

                let sealed_front = self.files.len() > 1;
                let front = self.files.front_mut().unwrap();
                if front.id_from < id_until && front.data_end.is_some() {
                    debug_assert!(
                        front.id_until >= id_until,
                        "id_until: {id_until}, front: {front:?}"
                    );
                    if front.mmap_mut.is_none() {
                        front.mmap_mut()?;
                    }
                    let offset = front.read_logs(id_until, id_until, &mut memo, buf_logs)?;
                    front.id_from = id_until;
                    front.data_start = Some(offset);
                }
                #[cfg(unix)]
                if sealed_front {
                    // A previous pre-publication error may already have advanced the
                    // logical start, so retry reclaim even when this purge is a no-op.
                    front.reclaim_sealed_prefix(|| Ok(()), || Ok(()))?;
                }
                #[cfg(not(unix))]
                let _ = sealed_front;
            } else if truncate_back {
                while !self.files.is_empty() && self.files.back().unwrap().id_from > id_from {
                    fs::remove_file(&self.files.back().unwrap().path)?;
                    self.files.pop_back();
                }
                if self.files.is_empty() {
                    self.add_file(wal_size, buf)?;
                    self.files.front_mut().unwrap().mmap_mut()?;
                }

                let back = self.files.back_mut().unwrap();
                if back.id_from == id_from {
                    if back.data_start.is_some() {
                        back.renew_incarnation();
                    }
                    back.id_until = id_from;
                    back.data_start = None;
                    back.data_end = None;
                } else if back.id_until >= id_from {
                    if back.mmap_mut.is_none() {
                        back.mmap_mut()?;
                    }
                    // offset always goes forwards
                    let offset = back.read_logs(id_from, id_from, &mut memo, buf_logs)?;
                    back.renew_incarnation();
                    back.id_until = id_from - 1;
                    // data_end is inclusive
                    back.data_end = Some(offset - 1);
                }
            }

            Ok(())
        })();
        self.active = self.files.len().checked_sub(1);
        let restored = if self.active.is_some() {
            self.active()
                .restore_active_capacity(wal_size)
                .and_then(|()| self.active().mmap_mut())
        } else {
            Err(Error::Integrity(
                "empty WAL layout after removal failure".into(),
            ))
        };
        shifted.and(restored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    static PATH: &str = "test_data";
    static MB2: u32 = 2 * 1024 * 1024;

    #[cfg(unix)]
    fn sealed_reclaim_fixture(name: &str) -> Result<WalFileSet, Error> {
        let path = format!(
            "{PATH}/{name}-{}-{}",
            std::process::id(),
            next_wal_incarnation()
        );
        fs::create_dir_all(&path)?;
        let mut set = WalFileSet::read(path, 16 * 1024 * 1024)?;
        set.active().mmap_mut()?;
        let mut header = Vec::new();
        for id in 1..=700 {
            header.clear();
            if id == 377 {
                set.roll_over(16 * 1024 * 1024, &mut header)?;
                header.clear();
            }
            set.active()
                .append_log(id, format!("retained-{id}").as_bytes(), &mut header)?;
        }
        header.clear();
        set.active().update_header(&mut header)?;
        set.active().flush()?;
        Ok(set)
    }

    #[cfg(unix)]
    fn retained_records(set: &mut WalFileSet) -> Result<Vec<(u64, Vec<u8>)>, Error> {
        let mut records = Vec::new();
        for file in &mut set.files {
            file.mmap()?;
            let mut part = Vec::new();
            file.read_logs(file.id_from, file.id_until, &mut None, &mut part)?;
            records.extend(part);
        }
        Ok(records)
    }

    #[cfg(unix)]
    #[test]
    fn active_purge_is_reclaimed_when_rollover_seals_front() -> Result<(), Error> {
        let path = format!(
            "{PATH}/active-purge-rollover-{}-{}",
            std::process::id(),
            next_wal_incarnation()
        );
        fs::create_dir_all(&path)?;
        let mut writer = WalFileSet::read(path.clone(), 16 * 1024 * 1024)?;
        writer.active().mmap_mut()?;
        for id in 1..=376 {
            writer
                .active()
                .append_log(id, format!("retained-{id}").as_bytes(), &mut Vec::new())?;
        }
        let mut reader = writer.clone_no_map();
        reader.active().mmap()?;
        let old_incarnation = reader.active().incarnation;
        let mut memo = None;
        reader
            .active()
            .read_logs(1, 186, &mut memo, &mut Vec::new())?;
        writer.shift_delete_logs(0, 187, 16 * 1024 * 1024, &mut Vec::new(), &mut Vec::new())?;
        assert_eq!(writer.files.len(), 1);
        assert_eq!(writer.active().incarnation, old_incarnation);
        assert_eq!(fs::metadata(&writer.active().path)?.len(), 16 * 1024 * 1024);
        writer.roll_over(16 * 1024 * 1024, &mut Vec::new())?;
        assert_eq!(writer.files.len(), 2);
        assert_ne!(writer.files[0].incarnation, old_incarnation);
        assert_eq!(
            (writer.files[0].id_from, writer.files[0].id_until),
            (187, 376)
        );
        assert_eq!(writer.files[0].data_start, Some(32));
        assert!(fs::metadata(&writer.files[0].path)?.len() < 16 * 1024 * 1024);
        assert_eq!(fs::metadata(&writer.active().path)?.len(), 16 * 1024 * 1024);
        for id in 377..=700 {
            writer
                .active()
                .append_log(id, format!("retained-{id}").as_bytes(), &mut Vec::new())?;
        }
        writer.active().update_header(&mut Vec::new())?;
        writer.active().flush()?;
        reader.refresh_from_no_mmap(&writer);
        assert!(reader.files[0].mmap.is_none());
        reader.files[0].mmap()?;
        reader.files[0].read_logs(187, 376, &mut memo, &mut Vec::new())?;
        let expected: Vec<_> = (187..=700)
            .map(|id| (id, format!("retained-{id}").into_bytes()))
            .collect();
        assert_eq!(retained_records(&mut reader)?, expected);
        let mut reopened = WalFileSet::read(path.clone(), 16 * 1024 * 1024)?;
        assert_eq!(retained_records(&mut reopened)?, expected);
        drop(reopened);
        drop(reader);
        drop(writer);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn sealed_front_reclaim_preserves_all_514_records_and_warmed_reader() -> Result<(), Error> {
        let mut writer = sealed_reclaim_fixture("sealed-front-records")?;
        let path = writer.base_path.clone();
        let unchanged = writer.files[0].incarnation;
        writer.shift_delete_logs(0, 1, 16 * 1024 * 1024, &mut Vec::new(), &mut Vec::new())?;
        assert_eq!(writer.files[0].incarnation, unchanged);
        assert_eq!(fs::metadata(&writer.files[0].path)?.len(), 16 * 1024 * 1024);
        let mut reader = writer.clone_no_map();
        reader.files[0].mmap()?;
        reader.files[1].mmap()?;
        let old_front = reader.files[0].incarnation;
        let successor = reader.files[1].incarnation;
        let mut memo = None;
        reader.files[0].read_logs(1, 186, &mut memo, &mut Vec::new())?;
        let mut header = Vec::new();
        writer.shift_delete_logs(0, 187, 16 * 1024 * 1024, &mut header, &mut Vec::new())?;
        assert_eq!(writer.files[0].id_from, 187);
        assert_eq!(writer.files[0].id_until, 376);
        assert_eq!(
            fs::metadata(&writer.files[0].path)?.len(),
            u64::from(writer.files[0].data_end.unwrap()) + 1
        );
        assert!(writer.files[0].len_max < 16 * 1024 * 1024);
        assert_eq!(fs::metadata(&writer.files[1].path)?.len(), 16 * 1024 * 1024);
        reader.refresh_from_no_mmap(&writer);
        assert_ne!(reader.files[0].incarnation, old_front);
        assert_eq!(reader.files[1].incarnation, successor);
        assert!(reader.files[0].mmap.is_none());
        assert!(reader.files[1].mmap.is_some());
        reader.files[0].mmap()?;
        let mut front_records = Vec::new();
        reader.files[0].read_logs(187, 376, &mut memo, &mut front_records)?;
        assert_eq!(front_records.len(), 190);
        let expected: Vec<_> = (187..=700)
            .map(|id| (id, format!("retained-{id}").into_bytes()))
            .collect();
        assert_eq!(retained_records(&mut reader)?, expected);
        let mut reopened = WalFileSet::read(path.clone(), 16 * 1024 * 1024)?;
        assert_eq!(retained_records(&mut reopened)?, expected);
        drop(reopened);
        drop(reader);
        drop(writer);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn sealed_front_publication_errors_preserve_old_or_new_complete_view() -> Result<(), Error> {
        let mut writer = sealed_reclaim_fixture("sealed-front-errors")?;
        let path = writer.base_path.clone();
        let mut reader = writer.clone_no_map();
        let front = &mut writer.files[0];
        front.mmap()?;
        let offset = front.read_logs(187, 187, &mut None, &mut Vec::new())?;
        front.id_from = 187;
        front.data_start = Some(offset);
        let old_incarnation = front.incarnation;
        assert!(
            front
                .reclaim_sealed_prefix(
                    || Err(Error::Generic("before publication".into())),
                    || Ok(())
                )
                .is_err()
        );
        assert_eq!(front.incarnation, old_incarnation);
        assert_eq!(fs::metadata(&front.path)?.len(), 16 * 1024 * 1024);
        let before = WalFile::read_from_file(front.path.clone())?;
        assert_eq!((before.id_from, before.id_until), (1, 376));
        assert!(!std::path::Path::new(&format!("{path}/.sealed-front-reclaim.stage")).exists());
        assert!(
            front
                .reclaim_sealed_prefix(
                    || Ok(()),
                    || Err(Error::Generic("after publication".into()))
                )
                .is_err()
        );
        assert_ne!(front.incarnation, old_incarnation);
        reader.refresh_from_no_mmap(&writer);
        let expected: Vec<_> = (187..=700)
            .map(|id| (id, format!("retained-{id}").into_bytes()))
            .collect();
        assert_eq!(retained_records(&mut reader)?, expected);
        let mut reopened = WalFileSet::read(path.clone(), 16 * 1024 * 1024)?;
        assert_eq!(retained_records(&mut reopened)?, expected);
        drop(reopened);
        drop(reader);
        drop(writer);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_sealed_stage_is_cleaned_only_with_valid_canonical_view() -> Result<(), Error> {
        let mut writer = sealed_reclaim_fixture("sealed-front-stage")?;
        let path = writer.base_path.clone();
        let stage_path = format!("{path}/.sealed-front-reclaim.stage");
        // Simulate a valid persisted append whose header has not caught up yet.
        writer
            .active()
            .append_log(701, b"recovered-tail", &mut Vec::new())?;
        writer.active().flush()?;
        writer.active().mmap_mut = None;
        fs::write(&stage_path, b"partial header")?;
        let mut reopened = WalFileSet::read(path.clone(), 16 * 1024 * 1024)?;
        reopened.check_integrity(&mut Vec::new(), true)?;
        reopened.cleanup_reclaim_stage(16 * 1024 * 1024)?;
        assert!(!std::path::Path::new(&stage_path).exists());
        assert_eq!(retained_records(&mut reopened)?.len(), 701);
        fs::write(&stage_path, b"partial header")?;
        let foreign_link = format!("{path}/stage-extra-link");
        fs::hard_link(&stage_path, &foreign_link)?;
        assert!(writer.cleanup_reclaim_stage(16 * 1024 * 1024).is_err());
        assert!(std::path::Path::new(&stage_path).exists());
        fs::remove_file(&foreign_link)?;
        // Invalid canonical records must refuse cleanup even for an owned stage.
        let mut corrupt = OpenOptions::new().write(true).open(&writer.files[0].path)?;
        use std::io::{Seek, SeekFrom};
        corrupt.seek(SeekFrom::Start(32 + 8))?;
        corrupt.write_all(&[0, 0, 0, 0])?;
        corrupt.sync_all()?;
        assert!(writer.cleanup_reclaim_stage(16 * 1024 * 1024).is_err());
        assert!(std::path::Path::new(&stage_path).exists());
        drop(corrupt);
        drop(reopened);
        drop(writer);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn compact_front_promoted_active_restores_capacity_and_reopens() -> Result<(), Error> {
        let mut writer = sealed_reclaim_fixture("sealed-front-active")?;
        let path = writer.base_path.clone();
        writer.shift_delete_logs(0, 187, 16 * 1024 * 1024, &mut Vec::new(), &mut Vec::new())?;
        let mut reader = writer.clone_no_map();
        reader.files[0].mmap()?;
        let compact_incarnation = reader.files[0].incarnation;
        writer.shift_delete_logs(
            200,
            u64::MAX,
            16 * 1024 * 1024,
            &mut Vec::new(),
            &mut Vec::new(),
        )?;
        assert_eq!(writer.files.len(), 1);
        assert_eq!(writer.active().len_max, 16 * 1024 * 1024);
        assert_eq!(fs::metadata(&writer.active().path)?.len(), 16 * 1024 * 1024);
        reader.refresh_from_no_mmap(&writer);
        assert_ne!(reader.active().incarnation, compact_incarnation);
        assert!(reader.active().mmap.is_none());
        writer
            .active()
            .append_log(200, b"new-tail", &mut Vec::new())?;
        writer.active().update_header(&mut Vec::new())?;
        writer.active().flush()?;
        drop(writer);
        drop(reader);
        let mut reopened = WalFileSet::read(path.clone(), 16 * 1024 * 1024)?;
        assert_eq!(reopened.active().len_max, 16 * 1024 * 1024);
        assert_eq!(
            retained_records(&mut reopened)?.last(),
            Some(&(200, b"new-tail".to_vec()))
        );
        drop(reopened);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn startup_compact_last_restores_capacity_and_active_purge_never_shrinks() -> Result<(), Error>
    {
        let mut writer = sealed_reclaim_fixture("sealed-front-restart")?;
        let path = writer.base_path.clone();
        writer.shift_delete_logs(0, 187, 16 * 1024 * 1024, &mut Vec::new(), &mut Vec::new())?;
        let successor = writer.files.pop_back().unwrap();
        fs::remove_file(&successor.path)?;
        drop(successor);
        drop(writer);
        let mut reopened = WalFileSet::read(path.clone(), 16 * 1024 * 1024)?;
        assert_eq!(reopened.active().len_max, 16 * 1024 * 1024);
        let incarnation = reopened.active().incarnation;
        reopened.shift_delete_logs(0, 188, 16 * 1024 * 1024, &mut Vec::new(), &mut Vec::new())?;
        assert_eq!(reopened.active().len_max, 16 * 1024 * 1024);
        assert_eq!(reopened.active().incarnation, incarnation);
        drop(reopened);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn first_id_full_purge_recreates_empty_writable_generation() -> Result<(), Error> {
        let mut writer = sealed_reclaim_fixture("sealed-front-empty-active")?;
        let path = writer.base_path.clone();
        writer.shift_delete_logs(0, 187, 16 * 1024 * 1024, &mut Vec::new(), &mut Vec::new())?;
        let compact_incarnation = writer.files[0].incarnation;
        assert_eq!(writer.files.len(), 2);
        writer.shift_delete_logs(
            187,
            u64::MAX,
            16 * 1024 * 1024,
            &mut Vec::new(),
            &mut Vec::new(),
        )?;
        assert_eq!(writer.files.len(), 1);
        assert_eq!(writer.active().wal_no, 1);
        assert_ne!(writer.active().incarnation, compact_incarnation);
        assert_eq!(writer.active().len_max, 16 * 1024 * 1024);
        assert!(writer.active().data_start.is_none());
        let header = WalFile::read_from_file(writer.active().path.clone())?;
        assert!(header.data_start.is_none());
        assert!(header.data_end.is_none());
        writer
            .active()
            .append_log(187, b"replacement-first", &mut Vec::new())?;
        writer.active().flush()?;
        drop(writer);
        let mut reopened = WalFileSet::read(path.clone(), 16 * 1024 * 1024)?;
        assert_eq!(
            retained_records(&mut reopened)?,
            vec![(187, b"replacement-first".to_vec())]
        );
        drop(reopened);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn active_restoration_error_is_not_a_writable_writer_head() -> Result<(), Error> {
        let mut writer = sealed_reclaim_fixture("sealed-front-restore-error")?;
        let path = writer.base_path.clone();
        writer.shift_delete_logs(0, 187, 16 * 1024 * 1024, &mut Vec::new(), &mut Vec::new())?;
        let successor = writer.files.pop_back().unwrap();
        fs::remove_file(&successor.path)?;
        drop(successor);
        writer.active = Some(0);
        let mut reader = writer.clone_no_map();
        reader.active().mmap()?;
        assert!(
            writer
                .active()
                .restore_active_capacity_with(16 * 1024 * 1024, || Err(Error::Generic(
                    "resize failed after unmap".into()
                )))
                .is_err()
        );
        // This is the exact readiness predicate used by Remove after its typed
        // error acknowledgement to leave the loop before Vote/Sync/Shutdown.
        assert!(!writer.writable_head_ready(16 * 1024 * 1024));
        reader.refresh_from_no_mmap(&writer);
        assert_eq!(retained_records(&mut reader)?.len(), 190);
        drop(reader);
        drop(writer);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn stage_cleanup_preserves_replaced_entry_and_canonical_permissions() -> Result<(), Error> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mut writer = sealed_reclaim_fixture("sealed-front-stage-identity")?;
        let path = writer.base_path.clone();
        let stage_path = format!("{path}/.sealed-front-reclaim.stage");
        let detached = format!("{path}/detached-owned-stage");
        let front = &mut writer.files[0];
        fs::set_permissions(&front.path, fs::Permissions::from_mode(0o600))?;
        front.mmap()?;
        let offset = front.read_logs(187, 187, &mut None, &mut Vec::new())?;
        front.id_from = 187;
        front.data_start = Some(offset);
        assert!(
            front
                .reclaim_sealed_prefix(
                    || {
                        assert_eq!(fs::metadata(&stage_path)?.mode() & 0o7777, 0o600);
                        fs::rename(&stage_path, &detached)?;
                        fs::write(&stage_path, b"replacement-must-survive")?;
                        Err(Error::Generic(
                            "before publication with replaced stage".into(),
                        ))
                    },
                    || Ok(())
                )
                .is_err()
        );
        assert_eq!(fs::read(&stage_path)?, b"replacement-must-survive");
        // Exact test-owned entries are removed explicitly, not by failed reclaim.
        fs::remove_file(&stage_path)?;
        fs::remove_file(&detached)?;
        assert!(
            front
                .reclaim_sealed_prefix(
                    || {
                        assert_eq!(fs::metadata(&stage_path)?.mode() & 0o7777, 0o600);
                        Ok(())
                    },
                    || {
                        fs::write(&stage_path, b"post-rename-entry-must-survive")?;
                        Err(Error::Generic(
                            "after publication with new stage entry".into(),
                        ))
                    }
                )
                .is_err()
        );
        assert_eq!(fs::metadata(&front.path)?.mode() & 0o7777, 0o600);
        assert_eq!(fs::read(&stage_path)?, b"post-rename-entry-must-survive");
        let admitted = fs::metadata(&stage_path)?;
        fs::set_permissions(
            &stage_path,
            fs::Permissions::from_mode((admitted.mode() & 0o777) ^ 0o200),
        )?;
        assert!(!WalFile::same_stage_identity(
            &admitted,
            &fs::metadata(&stage_path)?
        ));
        fs::set_permissions(&stage_path, fs::Permissions::from_mode(0o600))?;
        let admitted = fs::metadata(&stage_path)?;
        OpenOptions::new()
            .write(true)
            .open(&stage_path)?
            .set_len(0)?;
        assert!(!WalFile::same_stage_identity(
            &admitted,
            &fs::metadata(&stage_path)?
        ));
        drop(writer);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    fn append_read_logs() -> Result<(), Error> {
        let base_path = format!("{}/append_logs", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;
        let mut memo: Option<LogReadMemo> = None;
        let mut buf = Vec::with_capacity(32);

        let mut wal = WalFile::new(1, &base_path, 0, 0, MB2).unwrap();
        wal.create_file(&mut buf)?;
        wal.mmap_mut()?;

        let d1 = b"Hello World".as_slice();
        let d2 = b"I am Batman!".as_slice();
        let d3 = b"... and not the Joker!".as_slice();

        assert!(wal.data_start.is_none());
        assert!(wal.data_end.is_none());

        assert!(wal.has_space(d1.len() as u32));
        buf.clear();
        wal.append_log(1, d1, &mut buf)?;
        let start = wal.data_start.unwrap();
        assert_eq!(start, wal.offset_logs() as u32);
        let end = start + 8 + 4 + 4 + d1.len() as u32;
        assert_eq!(wal.data_end.unwrap(), end);
        assert_eq!(wal.id_from, 1);
        assert_eq!(wal.id_until, 1);

        assert!(wal.has_space(d2.len() as u32));
        buf.clear();
        wal.append_log(2, d2, &mut buf)?;
        assert_eq!(wal.data_start.unwrap(), start);
        let end = end + 1 + 8 + 4 + 4 + d2.len() as u32;
        assert_eq!(wal.data_end.unwrap(), end);
        assert_eq!(wal.id_from, 1);
        assert_eq!(wal.id_until, 2);

        assert!(wal.has_space(d3.len() as u32));
        buf.clear();
        wal.append_log(3, d3, &mut buf)?;
        assert_eq!(wal.data_start.unwrap(), start);
        let end = end + 1 + 8 + 4 + 4 + d3.len() as u32;
        assert_eq!(wal.data_end.unwrap(), end);
        assert_eq!(wal.id_from, 1);
        assert_eq!(wal.id_until, 3);

        buf.clear();
        wal.update_header(&mut buf)?;
        wal.flush()?;

        // make sure we can successfully read it
        let mut wal_disk = WalFile::read_from_file(wal.path.clone())?;
        wal_disk.mmap()?;
        assert_eq!(wal_disk.data_start.unwrap(), start);
        assert_eq!(wal_disk.data_end.unwrap(), end);
        assert_eq!(wal_disk.id_from, 1);
        assert_eq!(wal_disk.id_until, 3);

        let mut logs = Vec::with_capacity(3);
        buf.clear();
        wal_disk.read_logs(1, 3, &mut memo, &mut logs)?;
        assert_eq!(logs.len(), 3);

        let (id, data) = logs.first().unwrap();
        assert_eq!(id, &1);
        assert_eq!(data, d1);
        let (id, data) = logs.get(1).unwrap();
        assert_eq!(id, &2);
        assert_eq!(data, d2);
        let (id, data) = logs.get(2).unwrap();
        assert_eq!(id, &3);
        assert_eq!(data, d3);

        buf.clear();
        logs.clear();
        wal_disk.read_logs(2, 3, &mut memo, &mut logs)?;
        assert_eq!(logs.len(), 2);
        let (id, data) = logs.first().unwrap();
        assert_eq!(id, &2);
        assert_eq!(data, d2);
        let (id, data) = logs.get(1).unwrap();
        assert_eq!(id, &3);
        assert_eq!(data, d3);

        buf.clear();
        logs.clear();
        wal_disk.read_logs(2, 2, &mut memo, &mut logs)?;
        assert_eq!(logs.len(), 1);
        let (id, data) = logs.first().unwrap();
        assert_eq!(id, &2);
        assert_eq!(data, d2);

        buf.clear();
        logs.clear();
        assert!(wal_disk.read_logs(1, 4, &mut memo, &mut logs).is_err());
        assert!(wal_disk.read_logs(0, 2, &mut memo, &mut logs).is_err());

        Ok(())
    }

    #[test]
    fn convert_wal_header() -> Result<(), Error> {
        let base_path = format!("{}/convert_wal_header", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;

        // make sure we are cleaned up
        let path_with_no = format!("{base_path}/0000000000000001.wal");
        let _ = fs::remove_file(&path_with_no);

        let mut wal = WalFile::new(1, &base_path, 23, 1337, MB2).unwrap();
        assert!(wal.data_start.is_none());
        assert!(wal.data_end.is_none());
        let mut buf = Vec::with_capacity(28);
        wal.create_file(&mut buf)?;
        assert!(wal.data_start.is_none());
        assert!(wal.data_end.is_none());

        let wal_disk = WalFile::read_from_file(path_with_no.clone())?;
        assert_eq!(wal.version, wal_disk.version);
        assert_eq!(wal.path, wal_disk.path);
        assert_eq!(wal.wal_no, wal_disk.wal_no);
        assert_eq!(wal.id_from, wal_disk.id_from);
        assert_eq!(wal.id_until, wal_disk.id_until);
        assert_eq!(wal.data_start, wal_disk.data_start);
        assert_eq!(wal.data_end, wal_disk.data_end);
        assert_eq!(wal.len_max, wal_disk.len_max);

        let path_h1 = format!("{}/0000000000000001.wal", base_path);
        let path_h2 = format!("{}/0000000000000002.wal", base_path);
        let _ = fs::remove_file(&path_with_no);
        let _ = fs::remove_file(&path_h1);
        let _ = fs::remove_file(&path_h2);

        let mut set = WalFileSet {
            active: None,
            base_path,
            files: Default::default(),
        };
        buf.clear();
        set.add_file(MB2, &mut buf).unwrap();
        assert!(fs::exists(&path_h1)?);
        assert!(!fs::exists(&path_h2)?);

        buf.clear();
        set.add_file(MB2, &mut buf).unwrap();
        assert!(fs::exists(&path_h2)?);

        Ok(())
    }

    #[test]
    fn integrity_check() -> Result<(), Error> {
        let mut buf = Vec::new();
        let base_path = format!("{}/integrity_check", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;

        let mut files = VecDeque::with_capacity(4);
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 1,
            path: "".to_string(),
            id_from: 1,
            id_until: 10,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 2,
            path: "".to_string(),
            id_from: 11,
            id_until: 17,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 3,
            path: "".to_string(),
            id_from: 18,
            id_until: 33,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        let mut set = WalFileSet {
            active: Some(2),
            base_path: base_path.clone(),
            files,
        };
        set.check_integrity(&mut buf, false).unwrap();
        assert_eq!(set.active().wal_no, 3);

        let mut buf = Vec::with_capacity(28);
        set.add_file(MB2, &mut buf)?;
        set.check_integrity(&mut buf, false).unwrap();
        assert_eq!(set.active().wal_no, 3);

        // missing logs - invalid if_until -> next id_from
        let mut files = VecDeque::with_capacity(4);
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 1,
            path: "".to_string(),
            id_from: 1,
            id_until: 10,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 3,
            path: "".to_string(),
            id_from: 18,
            id_until: 33,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        let mut set = WalFileSet {
            active: Some(1),
            base_path: base_path.clone(),
            files,
        };
        assert!(set.check_integrity(&mut buf, false).is_err());

        let mut files = VecDeque::with_capacity(4);
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 1,
            path: "".to_string(),
            id_from: 1,
            id_until: 10,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 2,
            path: "".to_string(),
            id_from: 11,
            id_until: 17,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 4,
            path: "".to_string(),
            id_from: 18,
            id_until: 33,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        let mut set = WalFileSet {
            active: Some(2),
            base_path: base_path.clone(),
            files,
        };
        assert!(set.check_integrity(&mut buf, false).is_err());

        let mut files = VecDeque::with_capacity(4);
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 1,
            path: "".to_string(),
            id_from: 1,
            id_until: 10,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 2,
            path: "".to_string(),
            id_from: 11,
            id_until: 17,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        files.push_back(WalFile {
            incarnation: next_wal_incarnation(),
            version: 1,
            wal_no: 3,
            path: "".to_string(),
            id_from: 19,
            id_until: 33,
            // make integrity check work
            data_start: Some(32),
            data_end: Some(64),
            len_max: MB2,
            mmap: None,
            mmap_mut: None,
        });
        let mut set = WalFileSet {
            active: Some(2),
            base_path: base_path.clone(),
            files,
        };
        assert!(set.check_integrity(&mut buf, false).is_err());

        Ok(())
    }

    #[test]
    fn roll_over_purge_front() -> Result<(), Error> {
        let base_path = format!("{}/roll_over_purge_front", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;
        let mut buf = Vec::with_capacity(8);

        let mut wal = WalFileSet {
            active: None,
            base_path,
            files: Default::default(),
        };
        wal.add_file(MB2, &mut buf)?;
        wal.active().mmap_mut()?;

        let d1 = b"Hello World".as_slice();
        let d2 = b"I am Batman!".as_slice();
        let d3 = b"... and not the Joker!".as_slice();
        let d4 = b"I like Harley Quinn".as_slice();
        let d5 = b"... a lot".as_slice();

        buf.clear();
        wal.active().append_log(1, d1, &mut buf)?;
        buf.clear();
        wal.active().append_log(2, d2, &mut buf)?;
        assert_eq!(wal.files.len(), 1);
        assert_eq!(wal.active().wal_no, 1);

        buf.clear();
        wal.roll_over(MB2, &mut buf)?;
        assert_eq!(wal.files.len(), 2);
        // active file should be shifted, old mmap be removed and new active have an mmap_mut
        assert_eq!(wal.active().wal_no, 2);
        assert!(wal.files.front().unwrap().mmap_mut.is_none());
        assert!(wal.active().mmap_mut.is_some());

        buf.clear();
        wal.active().append_log(3, d3, &mut buf)?;
        buf.clear();
        wal.active().append_log(4, d4, &mut buf)?;
        buf.clear();
        wal.active().append_log(5, d5, &mut buf)?;

        let mut buf_logs = Vec::with_capacity(1);
        buf.clear();
        // this should be a noop
        wal.shift_delete_logs(0, 1, MB2, &mut buf, &mut buf_logs)?;
        let front = wal.files.front().unwrap();
        assert_eq!(front.id_from, 1);
        assert_eq!(front.data_start.unwrap() as usize, front.offset_logs());

        buf.clear();
        buf_logs.clear();
        wal.shift_delete_logs(0, 2, MB2, &mut buf, &mut buf_logs)?;
        let front = wal.files.front().unwrap();
        assert_eq!(front.id_from, 2);
        let start = 8 + 4 + 4 + d1.len() + front.offset_logs() + 1;
        assert_eq!(front.data_start.unwrap() as usize, start);

        buf.clear();
        buf_logs.clear();
        wal.shift_delete_logs(0, 3, MB2, &mut buf, &mut buf_logs)?;
        assert_eq!(wal.files.len(), 1);
        let front = wal.files.front().unwrap();
        assert_eq!(front.id_from, 3);
        assert_eq!(front.data_start.unwrap() as usize, front.offset_logs());

        Ok(())
    }

    #[test]
    fn roll_over_truncate_end() -> Result<(), Error> {
        let base_path = format!("{}/roll_over_truncate_end", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;
        let mut buf = Vec::with_capacity(8);

        let mut wal = WalFileSet {
            active: None,
            base_path,
            files: Default::default(),
        };
        wal.add_file(MB2, &mut buf)?;
        wal.active().mmap_mut()?;

        let d1 = b"Hello World".as_slice();
        let d2 = b"I am Batman!".as_slice();
        let d3 = b"... and not the Joker!".as_slice();
        let d4 = b"I like Harley Quinn".as_slice();
        let d5 = b"... a lot".as_slice();

        buf.clear();
        wal.active().append_log(1, d1, &mut buf)?;
        buf.clear();
        wal.active().append_log(2, d2, &mut buf)?;
        assert_eq!(wal.files.len(), 1);
        assert_eq!(wal.active().wal_no, 1);

        buf.clear();
        wal.roll_over(MB2, &mut buf)?;
        assert_eq!(wal.files.len(), 2);
        // active file should be shifted, old mmap be removed and new active have an mmap_mut
        assert_eq!(wal.active().wal_no, 2);
        assert!(wal.files.front().unwrap().mmap_mut.is_none());
        assert!(wal.active().mmap_mut.is_some());

        buf.clear();
        wal.active().append_log(3, d3, &mut buf)?;
        buf.clear();
        wal.active().append_log(4, d4, &mut buf)?;
        buf.clear();
        wal.active().append_log(5, d5, &mut buf)?;

        let mut buf_logs = Vec::with_capacity(1);
        buf.clear();
        // this should be a noop
        wal.shift_delete_logs(6, u64::MAX, MB2, &mut buf, &mut buf_logs)?;
        assert_eq!(wal.files.front().unwrap().id_from, 1);
        let back = wal.files.back().unwrap();
        assert_eq!(back.id_from, 3);
        assert_eq!(back.id_until, 5);
        let data_end = back.offset_logs() + 16 + d3.len() + 1 + 16 + d4.len() + 1 + 16 + d5.len();
        assert_eq!(back.data_end, Some(data_end as u32));

        buf.clear();
        buf_logs.clear();
        wal.shift_delete_logs(5, u64::MAX, MB2, &mut buf, &mut buf_logs)?;
        assert_eq!(wal.files.front().unwrap().id_from, 1);
        let back = wal.files.back().unwrap();
        assert_eq!(back.id_from, 3);
        assert_eq!(back.id_until, 4);
        let data_end = back.offset_logs() + 16 + d3.len() + 1 + 16 + d4.len();
        assert_eq!(back.data_end, Some(data_end as u32));

        buf.clear();
        buf_logs.clear();
        wal.shift_delete_logs(4, u64::MAX, MB2, &mut buf, &mut buf_logs)?;
        assert_eq!(wal.files.front().unwrap().id_from, 1);
        let back = wal.files.back().unwrap();
        assert_eq!(back.id_from, 3);
        assert_eq!(back.id_until, 3);
        let data_end = back.offset_logs() + 16 + d3.len();
        assert_eq!(back.data_end, Some(data_end as u32));

        buf.clear();
        buf_logs.clear();
        wal.shift_delete_logs(3, u64::MAX, MB2, &mut buf, &mut buf_logs)?;
        assert_eq!(wal.files.front().unwrap().id_from, 1);
        let back = wal.files.back().unwrap();
        assert_eq!(back.id_from, 3);
        assert_eq!(back.id_until, 3);
        assert_eq!(back.data_start, None);
        assert_eq!(back.data_end, None);

        buf.clear();
        buf_logs.clear();
        wal.shift_delete_logs(2, u64::MAX, MB2, &mut buf, &mut buf_logs)?;
        assert_eq!(wal.files.len(), 1);
        assert_eq!(wal.files.front().unwrap().id_from, 1);
        let back = wal.files.back().unwrap();
        assert_eq!(back.id_from, 1);
        assert_eq!(back.id_until, 1);
        let data_end = back.offset_logs() + 16 + d1.len();
        assert_eq!(back.data_end, Some(data_end as u32));

        buf.clear();
        buf_logs.clear();
        wal.shift_delete_logs(1, u64::MAX, MB2, &mut buf, &mut buf_logs)?;
        assert_eq!(wal.files.len(), 1);
        let back = wal.files.back().unwrap();
        assert_eq!(back.data_start, None);
        assert_eq!(back.data_end, None);

        Ok(())
    }

    #[test]
    fn reused_wal_number_rejects_a_memo_from_the_purged_generation() -> Result<(), Error> {
        let base_path = format!("{}/reused_wal_number_memo", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;

        let mut buf = Vec::with_capacity(32);
        let mut wal = WalFile::new(1, &base_path, 0, 0, MB2)?;
        wal.create_file(&mut buf)?;
        wal.mmap_mut()?;
        buf.clear();
        wal.append_log(10_001, b"new generation", &mut buf)?;

        // File number one was also used by the completely purged generation.
        // Its memo points beyond the new entry even though its log id is below
        // the new file's first retained index. Reusing that byte offset used to
        // make a real first entry look absent immediately after snapshot install.
        let mut memo = Some(LogReadMemo {
            wal_incarnation: next_wal_incarnation(),
            last_wal_no: 1,
            last_log_id: 42,
            data_end: 256,
        });
        let mut logs = Vec::with_capacity(1);
        wal.read_logs(10_001, 10_001, &mut memo, &mut logs)?;

        assert_eq!(logs, vec![(10_001, b"new generation".to_vec())]);
        fs::remove_dir_all(base_path)?;
        Ok(())
    }

    #[test]
    fn refresh_rebuilds_in_writer_order_when_only_the_front_identity_changes() -> Result<(), Error>
    {
        let base_path = format!("{}/refresh_partial_identity", PATH);
        let mut old_front = WalFile::new(1, &base_path, 1, 10, MB2)?;
        old_front.data_start = Some(32);
        old_front.data_end = Some(64);
        let mut suffix = WalFile::new(2, &base_path, 11, 20, MB2)?;
        suffix.data_start = Some(32);
        suffix.data_end = Some(64);
        let suffix_incarnation = suffix.incarnation;

        let mut reader = WalFileSet {
            active: Some(1),
            base_path: base_path.clone(),
            files: VecDeque::from([old_front, suffix]),
        };

        let mut replacement_front = WalFile::new(1, &base_path, 100, 110, MB2)?;
        replacement_front.data_start = Some(32);
        replacement_front.data_end = Some(96);
        let replacement_incarnation = replacement_front.incarnation;
        let mut retained_suffix = reader.files[1].clone_no_mmap();
        retained_suffix.id_until = 25;
        retained_suffix.data_end = Some(80);
        let writer = WalFileSet {
            active: Some(1),
            base_path,
            files: VecDeque::from([replacement_front, retained_suffix]),
        };

        reader.refresh_from_no_mmap(&writer);

        assert_eq!(reader.active, Some(1));
        assert_eq!(reader.files.len(), 2);
        assert_eq!(reader.files[0].wal_no, 1);
        assert_eq!(reader.files[0].incarnation, replacement_incarnation);
        assert_eq!(reader.files[0].id_from, 100);
        assert_eq!(reader.files[1].wal_no, 2);
        assert_eq!(reader.files[1].incarnation, suffix_incarnation);
        assert_eq!(reader.files[1].id_until, 25);
        assert_eq!(reader.files[1].data_end, Some(80));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn full_purge_replaces_stale_mmap_and_memo_across_reused_wal_numbers() -> Result<(), Error> {
        let base_path = format!("{}/full_purge_replaces_reader_generation", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;

        let mut header = Vec::with_capacity(32);
        let mut records = Vec::with_capacity(4);
        let mut writer = WalFileSet {
            active: None,
            base_path: base_path.clone(),
            files: VecDeque::new(),
        };
        writer.add_file(MB2, &mut header)?;
        writer.active().mmap_mut()?;
        header.clear();
        writer.active().append_log(1, b"old-1", &mut header)?;
        header.clear();
        writer.active().append_log(2, b"old-2", &mut header)?;

        let mut reader = writer.clone_no_map();
        reader.active().mmap()?;
        let old_incarnation = reader.active().incarnation;
        let mut memo = None;
        reader.active().read_logs(1, 2, &mut memo, &mut records)?;
        assert_eq!(records.len(), 2);
        assert!(reader.active().mmap.is_some());

        header.clear();
        records.clear();
        writer.shift_delete_logs(0, 3, MB2, &mut header, &mut records)?;
        header.clear();
        writer
            .active()
            .append_log(10_001, b"generation-b-1", &mut header)?;
        header.clear();
        writer.roll_over(MB2, &mut header)?;
        header.clear();
        writer
            .active()
            .append_log(10_002, b"generation-b-2", &mut header)?;
        header.clear();
        writer.roll_over(MB2, &mut header)?;
        header.clear();
        writer
            .active()
            .append_log(10_003, b"generation-b-3", &mut header)?;

        reader.refresh_from_no_mmap(&writer);
        assert_eq!(reader.files.len(), 3);
        assert_ne!(reader.files[0].incarnation, old_incarnation);
        assert!(reader.files.iter().all(|file| file.mmap.is_none()));

        records.clear();
        let mut generation_b = Vec::with_capacity(3);
        for (position, id) in (10_001..=10_003).enumerate() {
            let file = reader.files.get_mut(position).unwrap();
            file.mmap()?;
            records.clear();
            file.read_logs(id, id, &mut memo, &mut records)?;
            generation_b.append(&mut records);
        }
        assert_eq!(
            generation_b,
            vec![
                (10_001, b"generation-b-1".to_vec()),
                (10_002, b"generation-b-2".to_vec()),
                (10_003, b"generation-b-3".to_vec()),
            ]
        );

        let generation_b_incarnation = reader.files[0].incarnation;
        header.clear();
        records.clear();
        writer.shift_delete_logs(0, 10_004, MB2, &mut header, &mut records)?;
        header.clear();
        writer
            .active()
            .append_log(20_001, b"generation-c", &mut header)?;

        reader.refresh_from_no_mmap(&writer);
        assert_eq!(reader.files.len(), 1);
        assert_ne!(reader.files[0].incarnation, generation_b_incarnation);
        assert!(reader.files[0].mmap.is_none());
        reader.active().mmap()?;
        records.clear();
        reader
            .active()
            .read_logs(20_001, 20_001, &mut memo, &mut records)?;
        assert_eq!(records, vec![(20_001, b"generation-c".to_vec())]);

        drop(reader);
        drop(writer);
        fs::remove_dir_all(base_path)?;
        Ok(())
    }

    #[test]
    fn malformed_record_length_returns_integrity_error_instead_of_panicking() -> Result<(), Error> {
        let base_path = format!("{}/malformed_record_length", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;

        let mut header = Vec::with_capacity(32);
        let mut wal = WalFile::new(1, &base_path, 0, 0, MB2)?;
        wal.create_file(&mut header)?;
        wal.mmap_mut()?;
        header.clear();
        wal.append_log(1, b"one", &mut header)?;

        let length_offset = wal.data_start.unwrap() as usize + 8 + 4;
        header.clear();
        u32_to_bin(u32::MAX, &mut header)?;
        wal.mmap_mut.as_mut().unwrap()[length_offset..length_offset + 4].copy_from_slice(&header);

        let mut memo = None;
        let mut records = Vec::with_capacity(1);
        let error = wal
            .read_logs(1, 1, &mut memo, &mut records)
            .expect_err("overflowing record length must be rejected");
        assert!(matches!(error, Error::Integrity(_)));

        drop(wal);
        fs::remove_dir_all(base_path)?;
        Ok(())
    }

    #[test]
    fn duplicate_outer_log_id_is_rejected_even_when_the_record_count_matches() -> Result<(), Error>
    {
        let base_path = format!("{}/duplicate_outer_log_id", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;

        let mut header = Vec::with_capacity(32);
        let mut wal = WalFile::new(1, &base_path, 0, 0, MB2)?;
        wal.create_file(&mut header)?;
        wal.mmap_mut()?;
        header.clear();
        wal.append_log(1, b"one", &mut header)?;
        let second_start = wal.data_end.unwrap() as usize + 1;
        header.clear();
        wal.append_log(2, b"two", &mut header)?;
        header.clear();
        wal.append_log(3, b"three", &mut header)?;

        // The record CRC covers the payload, not this outer WAL id. Preserve
        // both payloads and their CRCs while duplicating id 1 in the slot that
        // the header claims is id 2. A count-only check accepted [1, 1].
        header.clear();
        u64_to_bin(1, &mut header)?;
        wal.mmap_mut.as_mut().unwrap()[second_start..second_start + 8].copy_from_slice(&header);

        let mut memo = None;
        let mut records = Vec::with_capacity(2);
        let error = wal
            .read_logs(1, 2, &mut memo, &mut records)
            .expect_err("the selected records must have the exact requested ids");
        assert!(matches!(error, Error::Integrity(_)));
        assert!(error.to_string().contains("expected log 2"), "{error}");

        drop(wal);
        fs::remove_dir_all(base_path)?;
        Ok(())
    }

    #[test]
    fn suffix_rewrite_renews_the_incarnation_before_memo_reuse() -> Result<(), Error> {
        let base_path = format!("{}/suffix_rewrite_incarnation", PATH);
        let _ = fs::remove_dir_all(&base_path);
        fs::create_dir_all(&base_path)?;

        let mut writer = WalFileSet::read(base_path.clone(), MB2)?;
        writer.active().mmap_mut()?;
        let mut header = Vec::with_capacity(32);
        writer.active().append_log(1, b"one", &mut header)?;
        header.clear();
        writer.active().append_log(2, b"old-two", &mut header)?;

        let mut reader = writer.clone_no_map();
        reader.active().mmap()?;
        let mut memo = None;
        let mut records = Vec::with_capacity(1);
        reader.active().read_logs(2, 2, &mut memo, &mut records)?;
        let old_incarnation = reader.active().incarnation;

        header.clear();
        records.clear();
        writer.shift_delete_logs(2, u64::MAX, MB2, &mut header, &mut records)?;
        header.clear();
        writer
            .active()
            .append_log(2, b"replacement-two-is-deliberately-longer", &mut header)?;
        header.clear();
        writer.active().append_log(3, b"three", &mut header)?;

        reader.refresh_from_no_mmap(&writer);
        assert_ne!(reader.active().incarnation, old_incarnation);
        reader.active().mmap()?;
        records.clear();
        reader.active().read_logs(3, 3, &mut memo, &mut records)?;
        assert_eq!(records, vec![(3, b"three".to_vec())]);

        drop(reader);
        drop(writer);
        fs::remove_dir_all(base_path)?;
        Ok(())
    }
}
