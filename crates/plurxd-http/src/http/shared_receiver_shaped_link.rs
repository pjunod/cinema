//! Test-only TCP hop. The Receiver still speaks pinned TLS to the actual Source.
//! Model TCP loss as deterministic retransmission delay, never corrupt TLS bytes.
//! Use netem for actual packet drops, congestion control and kernel buffering.
use std::{
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::{JoinHandle, JoinSet},
    time::{sleep_until, Instant},
};

#[derive(Clone, Copy)]
pub(crate) struct Profile {
    pub mbps: u32,
    pub delay: Duration,
    pub loss_percent: u8,
    /// Offset from link creation and duration, across old and new connections.
    pub outage: Option<(Duration, Duration)>,
}

struct Direction {
    free: Instant,
    bytes: u64,
}

// One serialization clock per direction, shared by *all* connections. Reserve
// wire time before propagation so a full pipe pays delay once per flight.
struct Schedule {
    mbps: AtomicU32,
    profile: Profile,
    start: Instant,
    lanes: [Mutex<Direction>; 2],
}

impl Schedule {
    fn new(profile: Profile) -> Self {
        assert!(profile.mbps > 0 && profile.loss_percent < 100);
        let start = Instant::now();
        Self {
            mbps: AtomicU32::new(profile.mbps),
            profile,
            start,
            lanes: std::array::from_fn(|_| {
                Mutex::new(Direction {
                    free: start,
                    bytes: 0,
                })
            }),
        }
    }

    fn arrival(&self, lane: usize, len: usize) -> Instant {
        let mut wire = self.lanes[lane].lock().expect("link schedule");
        let mut begin = wire.free.max(Instant::now());
        // Count virtual 1 KB packets across read boundaries. A lost packet
        // holds this direction for one extra RTT and consumes its bytes again.
        let losses = |n: u64| n / 1000 * u64::from(self.profile.loss_percent) / 100;
        let lost = losses(wire.bytes + len as u64) - losses(wire.bytes);
        wire.bytes += len as u64;
        let bits = (len as u64 + lost * 1000) * 8;
        let serialization = Duration::from_nanos(
            (bits * 1000).div_ceil(u64::from(self.mbps.load(Ordering::Relaxed))),
        );
        let cost = serialization + self.profile.delay * (2 * lost as u32);
        if let Some((offset, duration)) = self.profile.outage {
            let cut = self.start + offset;
            let back = cut + duration;
            if begin < back && begin + cost >= cut {
                // Pause in-flight work. New sends during the cut queue at its end.
                begin = begin.min(cut) + duration;
            }
        }
        wire.free = begin + cost;
        let mut arrival = wire.free + self.profile.delay;
        if let Some((offset, duration)) = self.profile.outage {
            let cut = self.start + offset;
            if (cut..cut + duration).contains(&arrival) {
                arrival = cut + duration;
            }
        }
        arrival
    }

    async fn pump(
        &self,
        lane: usize,
        mut input: ReadHalf<TcpStream>,
        mut output: WriteHalf<TcpStream>,
    ) -> io::Result<()> {
        // Bounded read-ahead keeps the link pipelined without buffering the title.
        let (tx, mut rx) = mpsc::channel::<(Instant, Vec<u8>)>(64);
        let read = async move {
            loop {
                let mut bytes = vec![0; 16 * 1024];
                let n = input.read(&mut bytes).await?;
                if n == 0 {
                    return Ok(());
                }
                bytes.truncate(n);
                let due = self.arrival(lane, n);
                if tx.send((due, bytes)).await.is_err() {
                    return Ok(());
                }
            }
        };
        let write = async move {
            while let Some((due, bytes)) = rx.recv().await {
                sleep_until(due).await;
                output.write_all(&bytes).await?;
            }
            output.shutdown().await
        };
        tokio::try_join!(read, write)?;
        Ok(())
    }

    async fn relay(&self, receiver: TcpStream, source: SocketAddr) -> io::Result<()> {
        let upstream = TcpStream::connect(source).await?;
        let (rx_read, rx_write) = tokio::io::split(receiver);
        let (src_read, src_write) = tokio::io::split(upstream);
        tokio::try_join!(
            self.pump(0, rx_read, src_write),
            self.pump(1, src_read, rx_write)
        )?;
        Ok(())
    }
}

pub(crate) struct Link {
    pub endpoint: SocketAddr,
    schedule: Arc<Schedule>,
    task: JoinHandle<()>,
}

impl Link {
    pub async fn between(source: &TcpListener, profile: Profile) -> io::Result<Self> {
        let address = source.local_addr()?;
        let listener = TcpListener::bind((address.ip(), 0)).await?;
        let endpoint = listener.local_addr()?;
        let schedule = Arc::new(Schedule::new(profile));
        let path = schedule.clone();
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    incoming = listener.accept() => {
                        let (receiver, _) = incoming.expect("shaped link accept");
                        let path = path.clone();
                        connections.spawn(async move { path.relay(receiver, address).await });
                    }
                    result = connections.join_next(), if !connections.is_empty() => {
                        // A peer may cancel a request at any point.
                        result.expect("active relay").expect("link task panicked").ok();
                    }
                }
            }
        });
        Ok(Self {
            endpoint,
            schedule,
            task,
        })
    }

    /// Affect future reservations, preserving work already queued on the wire.
    pub fn set_mbps(&self, mbps: u32) {
        assert!(mbps > 0);
        self.schedule.mbps.store(mbps, Ordering::Relaxed);
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // Dropping the JoinSet cancels any live pumps as well.
        self.task.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn shaped_link_serializes_competing_streams_and_recovers_loss() {
    let link = Schedule::new(Profile {
        mbps: 20,
        delay: Duration::from_millis(80),
        loss_percent: 1,
        outage: None,
    });
    let ms = |lane, n| (link.arrival(lane, n) - link.start).as_millis();
    assert_eq!(ms(1, 50_000), 100);
    assert_eq!(ms(1, 50_000), 280); // +20 ms serialization, +160 ms RTT, +0.4 ms retransmit
    assert_eq!(ms(0, 50_000), 100);
    assert_eq!(ms(1, 1_500), 281);
}

#[tokio::test(start_paused = true)]
async fn shaped_link_outage_includes_pending_and_new_connections() {
    let link = Schedule::new(Profile {
        mbps: 20,
        delay: Duration::from_millis(80),
        loss_percent: 0,
        outage: Some((Duration::from_secs(1), Duration::from_secs(20))),
    });
    tokio::time::advance(Duration::from_millis(950)).await;
    assert_eq!(link.arrival(1, 1000) - link.start, Duration::from_secs(21));
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(
        link.arrival(0, 250_000) - link.start,
        Duration::from_millis(21180)
    );
    tokio::time::advance(Duration::from_secs(20)).await;
    assert_eq!(
        link.arrival(1, 250_000) - link.start,
        Duration::from_millis(22130)
    );
}

#[tokio::test]
async fn shaped_link_paces_both_directions_without_changing_bytes() {
    let source = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = Profile {
        mbps: 100,
        delay: Duration::from_millis(20),
        loss_percent: 1,
        outage: None,
    };
    let link = Link::between(&source, profile).await.unwrap();
    let mut receiver = TcpStream::connect(link.endpoint).await.unwrap();
    let mut peer = source.accept().await.unwrap().0;
    let start = Instant::now();
    let payload = vec![42; 100_000];
    let mut received = vec![0; payload.len()];
    let exchange = async {
        receiver.write_all(b"GET").await.unwrap();
        let mut request = [0; 3];
        peer.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"GET");
        link.set_mbps(20);
        peer.write_all(&payload).await.unwrap();
        receiver.read_exact(&mut received).await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(5), exchange)
        .await
        .unwrap();
    assert_eq!(received, payload);
    assert!(start.elapsed() >= Duration::from_millis(120));
}
