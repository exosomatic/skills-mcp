//! A reader that hashes and measures content as it passes through, for uploads that are never
//! held in memory.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use sha2::{Digest as _, Sha256};
use skills_core::MAX_BYTES_PER_SKILL;
use tokio::io::{AsyncRead, ReadBuf};

/// Wraps a reader, hashing the bytes it yields. Fails once more than [`MAX_BYTES_PER_SKILL`] have
/// passed, since no single file can be bigger than a skill may be.
pub(crate) struct DigestTap<R> {
    inner: R,
    hasher: Sha256,
    size: u64,
    too_large: bool,
    reader_failed: bool,
}

/// What a [`DigestTap`] measured once its content was read to the end.
pub(crate) struct Measured {
    pub digest: String,
    pub size: u64,
}

impl<R> DigestTap<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            size: 0,
            too_large: false,
            reader_failed: false,
        }
    }

    /// True when the read stopped because the content was over the size limit.
    pub fn too_large(&self) -> bool {
        self.too_large
    }

    /// True when the inner reader failed, such as when the client disconnected mid-upload.
    pub fn reader_failed(&self) -> bool {
        self.reader_failed
    }

    /// The digest and size of everything read. Only meaningful after the content was read to the
    /// end without error.
    pub fn finish(self) -> Measured {
        Measured {
            digest: skills_core::digest_of_hash(&self.hasher.finalize()),
            size: self.size,
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for DigestTap<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let before = buf.filled().len();
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let fresh = &buf.filled()[before..];
                this.size += fresh.len() as u64;
                if this.size > MAX_BYTES_PER_SKILL {
                    // An error must leave nothing filled, as `AsyncRead` requires.
                    buf.set_filled(before);
                    this.too_large = true;
                    return Poll::Ready(Err(io::Error::other("file is larger than 16 MiB")));
                }
                this.hasher.update(fresh);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) => {
                this.reader_failed = true;
                Poll::Ready(Err(e))
            }
            other => other,
        }
    }
}
