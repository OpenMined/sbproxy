use anyhow::{anyhow, Context, Result};
use clap::Parser;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tracing::{error, info, warn};

#[derive(Parser, Debug, Clone)]
#[command(name = "sbproxy")]
#[command(about = "TCP to file-based proxy for MPC (SyftBox integration)")]
struct Args {
    /// This party's ID (0, 1, 2, ...)
    #[arg(long)]
    pid: usize,

    /// Total number of parties
    #[arg(long, default_value = "3")]
    parties: usize,

    /// Base directory for message files
    #[arg(long, default_value = "sandbox/mpc_messages")]
    data_dir: PathBuf,

    /// Base port for listening (for parties that connect TO us)
    /// In distributed mode, set this equal to sequre_base_port
    /// In local test mode, use different values to avoid port conflicts
    #[arg(long)]
    base_port: Option<u16>,

    /// Port where local Sequre listens (for parties that WE connect to)
    /// Sequre listens on sequre_base_port + offset for each connection
    #[arg(long, default_value = "8000")]
    sequre_base_port: u16,

    /// Poll interval in milliseconds
    #[arg(long, default_value = "10")]
    poll_ms: u64,

    /// Retry interval for connecting to Sequre (milliseconds)
    #[arg(long, default_value = "500")]
    connect_retry_ms: u64,
}

struct ChannelState {
    send_counter: AtomicU64,
    recv_counter: AtomicU64,
}

struct ProxyState {
    pid: usize,
    parties: usize,
    data_dir: PathBuf,
    poll_ms: u64,
    connect_retry_ms: u64,
    channels: HashMap<usize, Arc<ChannelState>>,
}

impl ProxyState {
    fn new(args: &Args) -> Self {
        let mut channels = HashMap::new();
        for other_pid in 0..args.parties {
            if other_pid != args.pid {
                channels.insert(
                    other_pid,
                    Arc::new(ChannelState {
                        send_counter: AtomicU64::new(0),
                        recv_counter: AtomicU64::new(0),
                    }),
                );
            }
        }

        Self {
            pid: args.pid,
            parties: args.parties,
            data_dir: args.data_dir.clone(),
            poll_ms: args.poll_ms,
            connect_retry_ms: args.connect_retry_ms,
            channels,
        }
    }

    fn channel_dir(&self, from_pid: usize, to_pid: usize) -> PathBuf {
        self.data_dir.join(format!("{}_to_{}", from_pid, to_pid))
    }

    fn ensure_dirs(&self) -> Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        for other_pid in 0..self.parties {
            if other_pid != self.pid {
                std::fs::create_dir_all(self.channel_dir(self.pid, other_pid))?;
                std::fs::create_dir_all(self.channel_dir(other_pid, self.pid))?;
            }
        }
        Ok(())
    }
}

/// Calculate Sequre's port for a connection between two parties
/// This matches Sequre's formula in comms.codon
fn sequre_port(base_port: u16, pid_a: usize, pid_b: usize, num_parties: usize) -> u16 {
    let min_pid = pid_a.min(pid_b);
    let max_pid = pid_a.max(pid_b);
    let offset_major = min_pid * num_parties - min_pid * (min_pid + 1) / 2;
    let offset_minor = max_pid - min_pid;
    base_port + (offset_major + offset_minor) as u16
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("sbproxy=info".parse().unwrap()),
        )
        .init();

    let args = Args::parse();

    // In distributed mode, sbproxy listens on the same ports Sequre would connect to
    // In local test mode, use separate base_port to avoid conflicts
    let base_port = args.base_port.unwrap_or(args.sequre_base_port);

    info!("Starting sbproxy for party {}", args.pid);
    info!("  parties: {}", args.parties);
    info!("  data_dir: {:?}", args.data_dir);
    info!("  base_port: {} (for incoming Sequre connections)", base_port);
    info!("  sequre_base_port: {} (Sequre's listen ports)", args.sequre_base_port);

    let state = Arc::new(ProxyState::new(&args));
    state.ensure_dirs()?;

    let mut handles = vec![];

    for other_pid in 0..args.parties {
        if other_pid == args.pid {
            continue;
        }

        let state = Arc::clone(&state);
        let args = args.clone();

        // Determine connection direction based on PID comparison
        // Lower PID listens in Sequre, so:
        // - If my_pid < other_pid: Sequre listens, sbproxy CONNECTS to Sequre
        // - If my_pid > other_pid: Sequre connects, sbproxy LISTENS for Sequre

        if args.pid < other_pid {
            // We (lower PID) - Sequre listens, we connect TO Sequre
            let sequre_port = sequre_port(args.sequre_base_port, args.pid, other_pid, args.parties);
            info!(
                "[CP{}] Will CONNECT to local Sequre at 127.0.0.1:{} for channel to CP{}",
                args.pid, sequre_port, other_pid
            );

            let handle = tokio::spawn(async move {
                if let Err(e) = run_connector(state, other_pid, sequre_port, args.connect_retry_ms).await {
                    error!("Connector for party {} failed: {}", other_pid, e);
                }
            });
            handles.push(handle);
        } else {
            // We (higher PID) - Sequre connects, we LISTEN for Sequre
            // In distributed mode: listen on same port Sequre would connect to
            // In local test mode: use offset base_port to avoid conflicts
            let listen_port = sequre_port(base_port, args.pid, other_pid, args.parties);
            info!(
                "[CP{}] Will LISTEN on 127.0.0.1:{} for Sequre connecting to CP{}",
                args.pid, listen_port, other_pid
            );

            let handle = tokio::spawn(async move {
                if let Err(e) = run_listener(state, other_pid, listen_port).await {
                    error!("Listener for party {} failed: {}", other_pid, e);
                }
            });
            handles.push(handle);
        }
    }

    info!("sbproxy-{} ready", args.pid);

    for handle in handles {
        handle.await?;
    }

    Ok(())
}

/// Listen for incoming connections from local Sequre (when Sequre is the connector)
async fn run_listener(state: Arc<ProxyState>, other_pid: usize, port: u16) -> Result<()> {
    let addr = format!("127.0.0.1:{}", port);
    let listener = TcpListener::bind(&addr)
        .await
        .with_context(|| format!("Failed to bind to {}", addr))?;

    info!(
        "[CP{}] Listening on {} for Sequre connections (channel to CP{})",
        state.pid, addr, other_pid
    );

    loop {
        let (socket, peer_addr) = listener.accept().await?;
        info!(
            "[CP{}] Accepted Sequre connection from {} (channel to CP{})",
            state.pid, peer_addr, other_pid
        );

        let state = Arc::clone(&state);
        let pid = state.pid;
        tokio::spawn(async move {
            if let Err(e) = handle_connection(socket, state, other_pid).await {
                error!("[CP{}] Connection error with CP{}: {}", pid, other_pid, e);
            }
        });
    }
}

/// Connect to local Sequre's listening port (when Sequre is the listener)
async fn run_connector(
    state: Arc<ProxyState>,
    other_pid: usize,
    sequre_port: u16,
    retry_ms: u64,
) -> Result<()> {
    let addr = format!("127.0.0.1:{}", sequre_port);
    let retry_interval = std::time::Duration::from_millis(retry_ms);

    info!(
        "[CP{}] Connecting to Sequre at {} (channel to CP{})",
        state.pid, addr, other_pid
    );

    // Retry connecting until Sequre is ready
    let socket = loop {
        match TcpStream::connect(&addr).await {
            Ok(s) => break s,
            Err(e) => {
                info!(
                    "[CP{}] Waiting for Sequre at {} (channel to CP{}): {}",
                    state.pid, addr, other_pid, e
                );
                tokio::time::sleep(retry_interval).await;
            }
        }
    };

    info!(
        "[CP{}] Connected to Sequre at {} (channel to CP{})",
        state.pid, addr, other_pid
    );

    handle_connection(socket, state, other_pid).await
}

/// Handle a bidirectional connection (works for both listen and connect modes)
async fn handle_connection(
    socket: TcpStream,
    state: Arc<ProxyState>,
    other_pid: usize,
) -> Result<()> {
    let (read_half, write_half) = socket.into_split();
    let read_half = Arc::new(Mutex::new(read_half));
    let write_half = Arc::new(Mutex::new(write_half));

    let channel = state
        .channels
        .get(&other_pid)
        .ok_or_else(|| anyhow!("No channel for party {}", other_pid))?
        .clone();

    // Spawn task: TCP read → file write (outgoing messages FROM local Sequre)
    let state_out = Arc::clone(&state);
    let read_half_out = Arc::clone(&read_half);
    let channel_out = Arc::clone(&channel);
    let outgoing = tokio::spawn(async move {
        if let Err(e) = tcp_to_file(state_out, read_half_out, channel_out, other_pid).await {
            if !e.to_string().contains("UnexpectedEof") {
                error!("[outgoing] Error: {}", e);
            }
        }
    });

    // Spawn task: file read → TCP write (incoming messages TO local Sequre)
    let state_in = Arc::clone(&state);
    let write_half_in = Arc::clone(&write_half);
    let channel_in = Arc::clone(&channel);
    let incoming = tokio::spawn(async move {
        if let Err(e) = file_to_tcp(state_in, write_half_in, channel_in, other_pid).await {
            error!("[incoming] Error: {}", e);
        }
    });

    tokio::select! {
        _ = outgoing => {
            info!("[CP{}] Outgoing task finished for CP{}", state.pid, other_pid);
        }
        _ = incoming => {
            info!("[CP{}] Incoming task finished for CP{}", state.pid, other_pid);
        }
    }

    Ok(())
}

/// Read from TCP socket (local Sequre), write to files (for remote party)
async fn tcp_to_file(
    state: Arc<ProxyState>,
    read_half: Arc<Mutex<tokio::net::tcp::OwnedReadHalf>>,
    channel: Arc<ChannelState>,
    other_pid: usize,
) -> Result<()> {
    let out_dir = state.channel_dir(state.pid, other_pid);

    loop {
        // Read message length (8 bytes) - Sequre uses sizeof(int) = 8 on 64-bit
        let mut len_buf = [0u8; 8];
        {
            let mut reader = read_half.lock().await;
            match reader.read_exact(&mut len_buf).await {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    info!("[CP{}→CP{}] Connection closed", state.pid, other_pid);
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            }
        }

        let msg_len = i64::from_ne_bytes(len_buf) as usize;

        // Read message data
        let mut data = vec![0u8; msg_len];
        {
            let mut reader = read_half.lock().await;
            reader.read_exact(&mut data).await?;
        }

        // Get next message ID
        let msg_id = channel.send_counter.fetch_add(1, Ordering::SeqCst);

        // Write to file: [length:8][data:N]
        let msg_file = out_dir.join(format!("{:08}.msg", msg_id));
        let ready_file = out_dir.join(format!("{:08}.ready", msg_id));

        let mut file_data = Vec::with_capacity(8 + msg_len);
        file_data.extend_from_slice(&len_buf);
        file_data.extend_from_slice(&data);
        std::fs::write(&msg_file, &file_data)?;
        std::fs::write(&ready_file, "")?;

        info!(
            "[CP{}→CP{}] Wrote msg {} ({} bytes) to file",
            state.pid, other_pid, msg_id, msg_len
        );
    }
}

/// Read from files (from remote party), write to TCP socket (local Sequre)
async fn file_to_tcp(
    state: Arc<ProxyState>,
    write_half: Arc<Mutex<tokio::net::tcp::OwnedWriteHalf>>,
    channel: Arc<ChannelState>,
    other_pid: usize,
) -> Result<()> {
    let in_dir = state.channel_dir(other_pid, state.pid);
    let poll_interval = std::time::Duration::from_millis(state.poll_ms);

    loop {
        let msg_id = channel.recv_counter.load(Ordering::SeqCst);
        let msg_file = in_dir.join(format!("{:08}.msg", msg_id));
        let ready_file = in_dir.join(format!("{:08}.ready", msg_id));

        if !ready_file.exists() {
            tokio::time::sleep(poll_interval).await;
            continue;
        }

        // Read message file
        let file_data = std::fs::read(&msg_file)?;
        if file_data.len() < 8 {
            warn!("[CP{}←CP{}] Message {} too short", state.pid, other_pid, msg_id);
            continue;
        }

        let len_buf: [u8; 8] = file_data[..8].try_into()?;
        let data = &file_data[8..];

        // Write to TCP socket
        {
            let mut writer = write_half.lock().await;
            writer.write_all(&len_buf).await?;
            writer.write_all(data).await?;
        }

        // Clean up files
        let _ = std::fs::remove_file(&ready_file);
        let _ = std::fs::remove_file(&msg_file);

        channel.recv_counter.fetch_add(1, Ordering::SeqCst);

        info!(
            "[CP{}←CP{}] Forwarded msg {} ({} bytes) from file",
            state.pid, other_pid, msg_id, data.len()
        );
    }
}
