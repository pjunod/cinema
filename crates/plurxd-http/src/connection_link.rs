//! What the kernel knows about the TCP connection behind a request.
//!
//! A response body sees only how fast its bytes are taken. Whether a slow one
//! was slowed by lost packets, by a long round trip or by a device that
//! stopped reading is in the kernel's `TCP_INFO` for that socket, and is gone
//! once the socket closes. The connection's own task holds a second
//! descriptor for its socket ([`ConnectionLink`]) and its requests borrow it
//! weakly ([`TcpLink`]), so a request can sample the connection but can never
//! keep it open.

/// The connection task's descriptor. Dropped with the connection.
pub(crate) struct ConnectionLink {
    #[cfg(target_os = "linux")]
    socket: std::sync::Arc<std::os::fd::OwnedFd>,
}

impl ConnectionLink {
    /// `None` where `TCP_INFO` is not read (every system but Linux) or when
    /// no descriptor is free: the connection is served either way.
    #[cfg(target_os = "linux")]
    pub(crate) fn open(stream: &tokio::net::TcpStream) -> Option<Self> {
        use std::os::fd::AsFd;
        let socket = stream.as_fd().try_clone_to_owned().ok()?;
        Some(Self {
            socket: std::sync::Arc::new(socket),
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn open(_stream: &tokio::net::TcpStream) -> Option<Self> {
        None
    }

    /// Give the descriptor back. The peer sees the connection end only when
    /// every descriptor for it is closed.
    pub(crate) fn close(self) {}

    pub(crate) fn share(&self) -> TcpLink {
        TcpLink {
            #[cfg(target_os = "linux")]
            socket: std::sync::Arc::downgrade(&self.socket),
        }
    }
}

/// A request's view of its connection.
#[derive(Clone)]
pub(crate) struct TcpLink {
    #[cfg(target_os = "linux")]
    socket: std::sync::Weak<std::os::fd::OwnedFd>,
}

impl TcpLink {
    /// `None` once the connection is closed, or when the kernel is too old to
    /// report every field.
    #[cfg(target_os = "linux")]
    pub(crate) fn sample(&self) -> Option<TcpSample> {
        linux::sample(self.socket.upgrade()?.as_ref())
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn sample(&self) -> Option<TcpSample> {
        None
    }
}

/// One reading of a connection. The counters run from its opening.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TcpSample {
    /// Smoothed round trip, and the shortest one the kernel remembers.
    pub(crate) rtt_us: u32,
    pub(crate) min_rtt_us: u32,
    /// The kernel's latest measured delivery rate, in bytes per second.
    pub(crate) delivery_rate: u64,
    /// Congestion window, in segments.
    pub(crate) congestion_window: u32,
    /// Bytes written by the server that the kernel has not sent yet.
    pub(crate) unsent_bytes: u32,
    pub(crate) sent_segments: u32,
    pub(crate) resent_segments: u32,
    /// Bytes the peer has acknowledged.
    pub(crate) acked_bytes: u64,
    /// Time the peer's receive window, not the congestion window, was what
    /// held the sender back. A device that stops reading does this, and so
    /// does a long queue on the way to one whose window is small.
    pub(crate) receiver_limited_us: u64,
}

#[cfg(target_os = "linux")]
mod linux {
    use super::TcpSample;
    use std::os::fd::{AsRawFd, OwnedFd};

    /// `struct tcp_info` from `linux/tcp.h` through `tcpi_sndbuf_limited`
    /// (Linux 4.10). `libc`'s glibc declaration stops at `total_retrans`. The
    /// kernel only ever appends to this structure.
    #[repr(C)]
    #[derive(Default)]
    struct TcpInfo {
        states: [u8; 8],
        /// `rto` through `rcv_ssthresh`.
        before_rtt: [u32; 15],
        rtt: u32,
        rttvar: u32,
        snd_ssthresh: u32,
        snd_cwnd: u32,
        /// `advmss` through `rcv_space`.
        before_total_retrans: [u32; 4],
        total_retrans: u32,
        pacing_rate: u64,
        max_pacing_rate: u64,
        bytes_acked: u64,
        bytes_received: u64,
        segs_out: u32,
        segs_in: u32,
        notsent_bytes: u32,
        min_rtt: u32,
        data_segs_in: u32,
        data_segs_out: u32,
        delivery_rate: u64,
        busy_time: u64,
        rwnd_limited: u64,
        sndbuf_limited: u64,
    }

    const _: () = {
        assert!(std::mem::offset_of!(TcpInfo, rtt) == 68);
        assert!(std::mem::offset_of!(TcpInfo, total_retrans) == 100);
        assert!(std::mem::offset_of!(TcpInfo, bytes_acked) == 120);
        assert!(std::mem::offset_of!(TcpInfo, delivery_rate) == 160);
        assert!(std::mem::size_of::<TcpInfo>() == 192);
    };

    pub(super) fn sample(socket: &OwnedFd) -> Option<TcpSample> {
        let mut info = TcpInfo::default();
        let mut length = std::mem::size_of::<TcpInfo>() as libc::socklen_t;
        // SAFETY: the descriptor is open for the whole call, and `info` is
        // `length` writable bytes for which every bit pattern is valid.
        let result = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_INFO,
                std::ptr::from_mut(&mut info).cast(),
                &mut length,
            )
        };
        if result != 0 || (length as usize) < std::mem::size_of::<TcpInfo>() {
            return None;
        }
        Some(TcpSample {
            rtt_us: info.rtt,
            min_rtt_us: info.min_rtt,
            delivery_rate: info.delivery_rate,
            congestion_window: info.snd_cwnd,
            unsent_bytes: info.notsent_bytes,
            sent_segments: info.data_segs_out,
            resent_segments: info.total_retrans,
            acked_bytes: info.bytes_acked,
            receiver_limited_us: info.rwnd_limited,
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The figures come from the live socket, and a request holding the link
    /// does not keep a closed connection open.
    #[tokio::test]
    async fn a_request_samples_its_connection_without_keeping_it_open() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let mut device = tokio::net::TcpStream::connect(listener.local_addr().expect("address"))
            .await
            .expect("connect");
        let (mut server, _) = listener.accept().await.expect("accept");
        let connection = ConnectionLink::open(&server).expect("a link");
        let link = connection.share();

        let opening = link.sample().expect("a sample");
        server.write_all(&[7; 4096]).await.expect("write");
        let mut received = [0; 4096];
        device.read_exact(&mut received).await.expect("read");
        // The device answering proves its acknowledgement arrived.
        device.write_all(b"x").await.expect("answer");
        server.read_exact(&mut [0; 1]).await.expect("answer");
        let closing = link.sample().expect("a sample");
        assert_eq!(closing.acked_bytes - opening.acked_bytes, 4096);
        assert!(closing.sent_segments > opening.sent_segments);
        assert!(closing.rtt_us > 0 && closing.congestion_window > 0);

        drop(server);
        connection.close();
        assert_eq!(device.read(&mut received).await.expect("end of stream"), 0);
        assert!(link.sample().is_none());
    }
}
