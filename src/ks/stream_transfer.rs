//! Raw KS stream transfer. A count is a byte count, including embedded zeros.
//! The third argument observes the running count after each 256-byte write.
use super::*;
use file_access::WriteFile;
use std::io::{Read, Seek, Write};

struct Transfer<'a> {
    destination: &'a Value,
    requested: Option<usize>,
    progress: Option<&'a Rc<Function>>,
    total: usize,
}

impl<'a> Transfer<'a> {
    fn parse(args: &'a [Value]) -> Result<Self, Fault> {
        let Some(destination @ (Value::ReadStream(_) | Value::LogFile(_) | Value::HttpOutput)) =
            args.first()
        else {
            return Err(Fault::api(7002, ""));
        };
        let requested = if args.len() > 1 {
            Some(stream_read::integer(&args[1..])? as u32 as usize)
        } else {
            None
        };
        let progress = match args.get(2) {
            None => None,
            Some(Value::Function(f)) => Some(f),
            Some(_) => return Err(Fault::api(7002, "")),
        };
        Ok(Self {
            destination,
            requested,
            progress,
            total: 0,
        })
    }

    fn next(&self, available: usize) -> usize {
        let left = self
            .requested
            .map_or(available, |n| n.saturating_sub(self.total).min(available));
        if self.progress.is_some() {
            left.min(256)
        } else {
            left
        }
    }

    // Enter KS only after both cursor guards and any file locks have been
    // dropped. A callback can inspect or reset either stream and can throw.
    fn advance(&mut self, runtime: &mut Runtime<'_>, count: usize) -> Result<(), Fault> {
        self.total += count;
        if let Some(callback) = self.progress {
            runtime.invoke_values(
                callback.clone(),
                &[Value::integer(self.total as i64)],
                None,
                "Stream.copyTo".into(),
            )?;
        }
        Ok(())
    }

    fn finish(self) -> Result<Value, Fault> {
        if self.total != 0 {
            if let Value::LogFile(file) = self.destination {
                let _log = file.lock_log()?;
                if let Some(handle) = file.file.borrow().as_ref() {
                    handle.sync_all().map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(Value::Bool(
            self.requested.is_none_or(|count| count == self.total),
        ))
    }
}

impl InputStream {
    fn transfer_memory(&self, target: &Self, file: bool, limit: usize) -> Result<usize, Fault> {
        fn copy(
            src: &mut StreamData,
            dst: &mut StreamData,
            file: bool,
            limit: usize,
        ) -> Result<usize, Fault> {
            if src.closed || dst.closed {
                return Err("stream closed".into());
            }
            let count = (src.data.len() - src.position).min(limit);
            if count == 0 {
                return Ok(0);
            }
            let data = &src.data[src.position..src.position + count];
            if file || dst.sql.is_some() || (src.virtual_text && dst.virtual_text) {
                dst.insert_text(data)?;
            } else {
                if dst.data.len().saturating_add(count) > 16 * 1024 * 1024 {
                    return Err("stream size limit".into());
                }
                dst.changed = true;
                dst.data.extend_from_slice(data);
                dst.copied_write_end = Some(dst.data.len());
            }
            src.position += count;
            src.copied_write_end = None;
            Ok(count)
        }
        if Arc::ptr_eq(&self.core, &target.core) {
            return Err("cannot copy a stream into itself".into());
        }
        // Always take the locks in the same order for opposite-direction copies.
        if Arc::as_ptr(&self.core) < Arc::as_ptr(&target.core) {
            let mut a = self.borrow_mut();
            let mut b = target.borrow_mut();
            copy(&mut a, &mut b, file, limit)
        } else {
            let mut b = target.borrow_mut();
            let mut a = self.borrow_mut();
            copy(&mut a, &mut b, file, limit)
        }
    }
}

impl Runtime<'_> {
    pub(super) fn write_transfer(&mut self, destination: &Value, data: &[u8]) -> Result<(), Fault> {
        match destination {
            Value::ReadStream(target) => {
                let mut target = target.borrow_mut();
                if target.closed {
                    return Err("stream closed".into());
                }
                target.insert_text(data)?;
            }
            Value::LogFile(file) => {
                let _guard = file.lock_log()?;
                let mut handle = file.file.borrow_mut();
                handle
                    .as_mut()
                    .ok_or("file closed")?
                    .write_all(data)
                    .map_err(|e| e.to_string())?;
            }
            Value::HttpOutput => {
                let (prefix, _, bad) = encoding_rs::WINDOWS_1251.encode(&self.output);
                if bad {
                    return Err("output cannot be encoded as Windows-1251".into());
                }
                let size = self
                    .binary_output
                    .as_ref()
                    .map_or(0, Vec::len)
                    .saturating_add(prefix.len())
                    .saturating_add(data.len());
                if size > crate::http_form::MAX_UPLOAD_BODY {
                    return Err("binary output size limit".into());
                }
                let bytes = self.binary_output.get_or_insert_with(Vec::new);
                bytes.extend_from_slice(&prefix);
                bytes.extend_from_slice(data);
                self.output.clear();
            }
            _ => return Err(Fault::api(7002, "")),
        }
        Ok(())
    }

    pub(super) fn copy_stream(
        &mut self,
        source: &InputStream,
        values: &[Value],
        file: bool,
    ) -> Result<Value, Fault> {
        // BRAS writes the generated XML with the one-argument form
        // `stream.copyTo(file)`.  Keep this path independent from the
        // callback/count argument parser.  Besides avoiding needless
        // conversions for a complete packet, it prevents a legacy callback
        // object from retaining the source cursor while the destination file
        // is being flushed.
        if let [Value::LogFile(destination)] = values {
            let (start, chunk) = {
                let s = source.borrow();
                if s.closed {
                    return Err("stream closed".into());
                }
                (s.position, s.data[s.position..].to_vec())
            };
            self.write_transfer(&Value::LogFile(destination.clone()), &chunk)?;
            let mut s = source.borrow_mut();
            if s.closed {
                return Err("stream closed".into());
            }
            s.position = start.saturating_add(chunk.len()).min(s.data.len());
            s.copied_write_end = None;
            let _log = destination.lock_log()?;
            if let Some(handle) = destination.file.borrow().as_ref() {
                handle.sync_all().map_err(|e| e.to_string())?;
            }
            return Ok(Value::Bool(true));
        }
        let mut transfer = Transfer::parse(values)?;
        // Cap callback-driven copies even if KS repeatedly rewinds the input.
        let mut remaining = {
            let s = source.borrow();
            if s.closed {
                return Err("stream closed".into());
            }
            s.data.len() - s.position
        };
        loop {
            let limit = transfer.next(remaining);
            if limit == 0 {
                break;
            }
            crate::execution::check()?;
            let count = if let Value::ReadStream(target) = transfer.destination {
                source.transfer_memory(target, file, limit)?
            } else {
                // Do not hold the source stream lock while writing to a file or
                // HTTP response.  Some KS hosts expose the XML stream through
                // another alias whose cursor is shared with the destination
                // callback.  Holding this guard across write_transfer can then
                // deadlock on the reverse lock order.  Take a bounded copy,
                // release the source guard, write it, and advance the source
                // cursor only after the write has succeeded.
                let (start, chunk) = {
                    let s = source.borrow();
                    if s.closed {
                        return Err("stream closed".into());
                    }
                    let count = limit.min(s.data.len().saturating_sub(s.position));
                    (s.position, s.data[s.position..s.position + count].to_vec())
                };
                let count = chunk.len();
                if let Err(error) = self.write_transfer(transfer.destination, &chunk) {
                    return Err(error);
                }
                let mut s = source.borrow_mut();
                if s.closed {
                    return Err("stream closed".into());
                }
                s.position = start.saturating_add(count).min(s.data.len());
                s.copied_write_end = None;
                count
            };
            if count == 0 {
                break;
            }
            remaining -= count;
            transfer.advance(self, count)?;
        }
        let result = transfer.finish();
        result
    }

    pub(super) fn copy_writable_file(
        &mut self,
        source: &Arc<WriteFile>,
        values: &[Value],
    ) -> Result<Value, Fault> {
        let mut transfer = Transfer::parse(values)?;
        if matches!(transfer.destination, Value::LogFile(target) if Arc::ptr_eq(source, target)) {
            return Err("cannot copy a stream into itself".into());
        }
        let available = {
            let _log = source.lock_log()?;
            let mut handle = source.file.borrow_mut();
            let file = handle.as_mut().ok_or("file closed")?;
            file.metadata()
                .map_err(|e| e.to_string())?
                .len()
                .saturating_sub(file.stream_position().map_err(|e| e.to_string())?)
        };
        let mut remaining = available.min(transfer.requested.map_or(u64::MAX, |n| n as u64));
        if remaining > crate::http_form::MAX_UPLOAD_BODY as u64 {
            return Err("file stream size/type limit".into());
        }
        let mut buffer = vec![0; transfer.next(remaining as usize).min(65536)];
        while remaining > 0 {
            crate::execution::check()?;
            let chunk = buffer.len().min(remaining as usize);
            let count = {
                let _log = source.lock_log()?;
                let mut handle = source.file.borrow_mut();
                handle
                    .as_mut()
                    .ok_or("file closed")?
                    .read(&mut buffer[..chunk])
                    .map_err(|e| e.to_string())?
            };
            if count == 0 {
                break;
            }
            self.write_transfer(transfer.destination, &buffer[..count])?;
            remaining -= count as u64;
            transfer.advance(self, count)?;
        }
        transfer.finish()
    }
}
