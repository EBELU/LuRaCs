//! Direct Linux `AF_BLUETOOTH` `L2CAP` `ATT` (`CID = 4`) `GATT` client fallback.
//!
//! `BlueZ`'s userspace daemon (`bluetoothd`) closes the `ATT` channel whenever a peripheral
//! pipelines overlapping `ATT` requests on connect (such as `Microchip` `RN487x`/`BM7x` modules
//! used in `RaySID`, which transmit `0x02 Exchange MTU` and `0x06 Find By Type Value` back-to-back).
//! Opening a kernel `SOCK_SEQPACKET` `L2CAP` socket directly on `ATT_CID = 4` claims the `ATT`
//! bearer directly from the Linux kernel without requiring elevated privileges or disturbing
//! `bluetoothd`.

use std::collections::{HashSet, VecDeque};
use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use btleplug::api::AddressType;
use tokio::io::unix::AsyncFd;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::LinkError;
use super::ble::{BleConnected, BlePeripheralHandle, missing_characteristic_error};
use crate::runner::CancelToken;

const ATT_CID: u16 = 0x0004;
const ATT_ERR_ATTR_NOT_FOUND: u8 = 0x0A;
const ATT_ERR_REQ_NOT_SUPPORTED: u8 = 0x06;
const ATT_MAX_PDU_LEN: usize = 517;
const ATT_OP_ERROR_RSP: u8 = 0x01;
const ATT_OP_FIND_INFO_REQ: u8 = 0x04;
const ATT_OP_FIND_INFO_RSP: u8 = 0x05;
const ATT_OP_HANDLE_CNF: u8 = 0x1E;
const ATT_OP_HANDLE_IND: u8 = 0x1D;
const ATT_OP_HANDLE_NOTIFY: u8 = 0x1B;
const ATT_OP_READ_BY_TYPE_REQ: u8 = 0x08;
const ATT_OP_READ_BY_TYPE_RSP: u8 = 0x09;
const ATT_OP_WRITE_CMD: u8 = 0x52;
const ATT_OP_WRITE_REQ: u8 = 0x12;
const ATT_OP_WRITE_RSP: u8 = 0x13;
const ATT_REQ_TIMEOUT: Duration = Duration::from_secs(5);

const BDADDR_BREDR: u8 = 0x00;
const BDADDR_LE_PUBLIC: u8 = 0x01;
const BDADDR_LE_RANDOM: u8 = 0x02;
const BT_SECURITY: libc::c_int = 4;
const BT_SECURITY_LOW: u8 = 1;
const BTPROTO_L2CAP: libc::c_int = 0;
const SOL_BLUETOOTH: libc::c_int = 274;

const GATT_CCCD_UUID16: u16 = 0x2902;
const GATT_CHAR_DECL_UUID16: u16 = 0x2803;
const GATT_CHAR_PROP_INDICATE: u8 = 0x20;
const GATT_CHAR_PROP_NOTIFY: u8 = 0x10;
const GATT_PRIMARY_SVC_UUID16: u16 = 0x2800;
const GATT_SECONDARY_SVC_UUID16: u16 = 0x2801;

const L2CAP_RETRY_ATTEMPTS: usize = 6;
const L2CAP_RETRY_DELAY: Duration = Duration::from_millis(200);

const MICROCHIP_UART_RX_UUID: u128 = 0x4953_5343_1e4d_4bd9_ba61_23c6_4724_9616;
const MICROCHIP_UART_TX_UUID: u128 = 0x4953_5343_8841_43f4_a8d4_ecbe_3472_9bb3;

static DIRECT_ATT_ADDRESSES: OnceLock<StdMutex<HashSet<[u8; 6]>>> = OnceLock::new();

#[repr(C)]
struct BtSecurity {
    level: u8,
    key_size: u8,
}

#[derive(Clone, Copy, Debug)]
struct DiscoveredChar {
    decl_handle: u16,
    properties: u8,
    uuid: Uuid,
    value_handle: u16,
}

struct LinuxAttPeripheral {
    fd: Mutex<Option<Arc<AsyncFd<OwnedFd>>>>,
    reader_task: Mutex<Option<JoinHandle<()>>>,
    write_handle: u16,
    write_lock: Arc<Mutex<()>>,
}

#[repr(C)]
struct SockAddrL2 {
    l2_family: libc::sa_family_t,
    l2_psm: u16,
    l2_bdaddr: [u8; 6],
    l2_cid: u16,
    l2_bdaddr_type: u8,
    _pad: u8,
}

#[async_trait]
impl BlePeripheralHandle for LinuxAttPeripheral {
    #[expect(
        unsafe_code,
        reason = "Shuts down the raw Linux L2CAP ATT socket descriptor via libc::shutdown"
    )]
    async fn disconnect(&self) {
        let fd_opt = self.fd.lock().await.take();
        if let Some(fd) = fd_opt.as_ref() {
            // SAFETY: Valid owned socket descriptor; `SHUT_RDWR` wakes any parked reader/writer.
            unsafe {
                libc::shutdown(fd.as_raw_fd(), libc::SHUT_RDWR);
            }
        }
        let task_opt = self.reader_task.lock().await.take();
        if let Some(handle) = task_opt {
            handle.abort();
            drop(handle.await);
        }
        drop(fd_opt);
    }

    async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError> {
        let fd = self
            .fd
            .lock()
            .await
            .as_ref()
            .cloned()
            .ok_or_else(|| LinkError::Disconnected("BLE L2CAP ATT channel closed".into()))?;
        let handle_le = self.write_handle.to_le_bytes();
        let mut pdu = Vec::with_capacity(3_usize.saturating_add(chunk.len()));
        pdu.push(ATT_OP_WRITE_CMD);
        pdu.extend_from_slice(&handle_le);
        pdu.extend_from_slice(chunk);
        write_att_pdu(&fd, &self.write_lock, &pdu).await
    }
}

impl Drop for LinuxAttPeripheral {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.reader_task.try_lock()
            && let Some(handle) = guard.take()
        {
            handle.abort();
        }
    }
}

const fn bt_base_uuid(uuid16: u16) -> Uuid {
    let base: u128 = 0x0000_0000_0000_1000_8000_0080_5F9B_34FB;
    Uuid::from_u128(base | ((uuid16 as u128) << 96))
}

fn direct_att_set() -> &'static StdMutex<HashSet<[u8; 6]>> {
    DIRECT_ATT_ADDRESSES.get_or_init(|| StdMutex::new(HashSet::new()))
}

const fn is_incoming_att_request(opcode: u8) -> bool {
    matches!(
        opcode,
        0x02 | 0x04 | 0x06 | 0x08 | 0x0A | 0x0C | 0x0E | 0x10 | 0x12 | 0x16 | 0x18 | 0x20
    )
}

const fn is_transient_connect_errno(raw_os_error: Option<i32>) -> bool {
    matches!(
        raw_os_error,
        Some(
            libc::EBUSY
                | libc::EALREADY
                | libc::ECONNABORTED
                | libc::EAGAIN
                | libc::ETIMEDOUT
                | libc::ECONNRESET
                | libc::EHOSTDOWN
        )
    )
}

fn parse_att_uuid(raw: &[u8]) -> Option<Uuid> {
    match raw {
        [lo, hi] => Some(bt_base_uuid(u16::from_le_bytes([*lo, *hi]))),
        bytes if bytes.len() == 16 => {
            let mut be = [0_u8; 16];
            for (dst, src) in be.iter_mut().zip(bytes.iter().rev()) {
                *dst = *src;
            }
            Some(Uuid::from_bytes(be))
        }
        _ => None,
    }
}

/// Returns `true` if the target GATT UUID pair belongs to a peripheral family (such as
/// `Microchip` `RN487x`/`BM7x` Transparent `UART`) known to trigger `BlueZ` `bluetoothd`
/// `ATT` channel teardowns on connect.
#[must_use]
pub(super) const fn requires_direct_att_for_uuids(write_uuid: Uuid, notify_uuid: Uuid) -> bool {
    write_uuid.as_u128() == MICROCHIP_UART_TX_UUID
        && notify_uuid.as_u128() == MICROCHIP_UART_RX_UUID
}

/// Returns `true` if `address` previously required the direct Linux `L2CAP` `ATT` fallback.
#[must_use]
pub(super) fn prefers_direct_att(address: &str) -> bool {
    let Ok(bdaddr) = parse_bdaddr_le(address) else {
        return false;
    };
    direct_att_set()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&bdaddr)
}

/// Records `address` so future reconnects use the direct Linux `L2CAP` `ATT` channel immediately.
pub(super) fn mark_prefers_direct_att(address: &str) {
    if let Ok(bdaddr) = parse_bdaddr_le(address) {
        direct_att_set()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(bdaddr);
    }
}

/// Parses a colon- or hyphen-separated `BLE` `MAC` address into Linux little-endian `bdaddr_t` bytes.
fn parse_bdaddr_le(address: &str) -> Result<[u8; 6], LinkError> {
    let trimmed = address.trim();
    let sep = if trimmed.contains(':') { ':' } else { '-' };
    let mut out = [0_u8; 6];
    let mut count = 0_usize;
    for part in trimmed.split(sep) {
        if part.len() != 2 || count >= 6 {
            return Err(LinkError::Fatal(format!(
                "invalid BLE MAC address {address:?}"
            )));
        }
        let byte = u8::from_str_radix(part, 16)
            .map_err(|_err| LinkError::Fatal(format!("invalid BLE MAC address {address:?}")))?;
        let Some(slot) = out.get_mut(5_usize.saturating_sub(count)) else {
            return Err(LinkError::Fatal(format!(
                "invalid BLE MAC address {address:?}"
            )));
        };
        *slot = byte;
        count = count.saturating_add(1);
    }
    if count != 6 {
        return Err(LinkError::Fatal(format!(
            "invalid BLE MAC address {address:?}"
        )));
    }
    Ok(out)
}

#[expect(
    unsafe_code,
    reason = "Reads sequenced ATT PDUs from the raw Linux L2CAP socket via libc::recv"
)]
async fn read_att_pdu(fd: &AsyncFd<OwnedFd>) -> Result<Vec<u8>, LinkError> {
    let mut buf = [0_u8; ATT_MAX_PDU_LEN];
    loop {
        let mut guard = fd
            .readable()
            .await
            .map_err(|err| LinkError::Disconnected(format!("ATT poll readable failed: {err}")))?;
        match guard.try_io(|inner| {
            // SAFETY: `inner` owns a valid open `SOCK_SEQPACKET` descriptor and `buf` is valid writable storage.
            let n = unsafe {
                libc::recv(
                    inner.as_raw_fd(),
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                    0,
                )
            };
            if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                usize::try_from(n).map_err(io::Error::other)
            }
        }) {
            Ok(Ok(0)) => {
                return Err(LinkError::Disconnected(
                    "ATT L2CAP channel closed by peer".into(),
                ));
            }
            Ok(Ok(n)) => {
                return buf.get(..n).map(<[u8]>::to_vec).ok_or_else(|| {
                    LinkError::Disconnected(format!(
                        "ATT L2CAP recv length {n} exceeded MTU {}",
                        buf.len()
                    ))
                });
            }
            Ok(Err(err)) => {
                return Err(LinkError::Disconnected(format!(
                    "ATT L2CAP recv failed: {err}"
                )));
            }
            Err(_would_block) => {}
        }
    }
}

#[expect(
    unsafe_code,
    reason = "Writes sequenced ATT PDUs to the raw Linux L2CAP socket via libc::send"
)]
async fn write_att_pdu(
    fd: &AsyncFd<OwnedFd>,
    write_lock: &Mutex<()>,
    pkt: &[u8],
) -> Result<(), LinkError> {
    let _lock = write_lock.lock().await;
    loop {
        let mut guard = fd
            .writable()
            .await
            .map_err(|err| LinkError::Disconnected(format!("ATT poll writable failed: {err}")))?;
        match guard.try_io(|inner| {
            // SAFETY: `inner` owns a valid open `SOCK_SEQPACKET` descriptor and `pkt` is valid readable storage.
            let n = unsafe {
                libc::send(
                    inner.as_raw_fd(),
                    pkt.as_ptr().cast::<libc::c_void>(),
                    pkt.len(),
                    libc::MSG_NOSIGNAL,
                )
            };
            if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }) {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(err)) => {
                return Err(LinkError::Disconnected(format!(
                    "ATT L2CAP send failed: {err}"
                )));
            }
            Err(_would_block) => {}
        }
    }
}

/// Sends an `ATT` client request and awaits its matching response (`expected_rsp` or `ATT_OP_ERROR_RSP`),
/// while synchronously answering any interleaved peer `ATT` requests or indications.
async fn att_transaction(
    fd: &AsyncFd<OwnedFd>,
    write_lock: &Mutex<()>,
    req: &[u8],
    expected_rsp: u8,
    early_notifs: &mut VecDeque<(u16, Vec<u8>)>,
) -> Result<Vec<u8>, LinkError> {
    let req_opcode = *req
        .first()
        .ok_or_else(|| LinkError::Fatal("empty ATT request".into()))?;
    write_att_pdu(fd, write_lock, req).await?;

    tokio::time::timeout(ATT_REQ_TIMEOUT, async {
        loop {
            let pdu = read_att_pdu(fd).await?;
            match pdu.as_slice() {
                [op, ..] if *op == expected_rsp => return Ok(pdu),
                [ATT_OP_ERROR_RSP, failed_op, _, _, _, ..] if *failed_op == req_opcode => {
                    return Ok(pdu);
                }
                [op, ..] if is_incoming_att_request(*op) => {
                    let err_rsp = [ATT_OP_ERROR_RSP, *op, 0x00, 0x00, ATT_ERR_REQ_NOT_SUPPORTED];
                    write_att_pdu(fd, write_lock, &err_rsp).await?;
                }
                [ATT_OP_HANDLE_NOTIFY, lo, hi, payload @ ..] => {
                    let handle = u16::from_le_bytes([*lo, *hi]);
                    early_notifs.push_back((handle, payload.to_vec()));
                }
                [ATT_OP_HANDLE_IND, lo, hi, payload @ ..] => {
                    let handle = u16::from_le_bytes([*lo, *hi]);
                    write_att_pdu(fd, write_lock, &[ATT_OP_HANDLE_CNF]).await?;
                    early_notifs.push_back((handle, payload.to_vec()));
                }
                _ => {}
            }
        }
    })
    .await
    .map_err(|_elapsed| LinkError::Timeout(ATT_REQ_TIMEOUT))?
}

async fn discover_all_characteristics(
    fd: &AsyncFd<OwnedFd>,
    write_lock: &Mutex<()>,
    early_notifs: &mut VecDeque<(u16, Vec<u8>)>,
) -> Result<Vec<DiscoveredChar>, LinkError> {
    let mut chars = Vec::new();
    let mut start_handle: u16 = 0x0001;
    let char_type = GATT_CHAR_DECL_UUID16.to_le_bytes();

    loop {
        let start_le = start_handle.to_le_bytes();
        let req = [
            ATT_OP_READ_BY_TYPE_REQ,
            start_le[0],
            start_le[1],
            0xFF,
            0xFF,
            char_type[0],
            char_type[1],
        ];
        let rsp =
            att_transaction(fd, write_lock, &req, ATT_OP_READ_BY_TYPE_RSP, early_notifs).await?;
        let body = match rsp.as_slice() {
            [ATT_OP_ERROR_RSP, _, _, _, ATT_ERR_ATTR_NOT_FOUND, ..] => break,
            [ATT_OP_ERROR_RSP, _, _, _, err_code, ..] => {
                return Err(LinkError::Disconnected(format!(
                    "ATT characteristic discovery failed with error 0x{err_code:02x}"
                )));
            }
            [_, entry_len_u8, rest @ ..] => {
                let entry_len = usize::from(*entry_len_u8);
                if !matches!(entry_len, 7 | 21) || rest.len() < entry_len {
                    return Err(LinkError::Disconnected(format!(
                        "invalid ATT characteristic declaration length {entry_len}"
                    )));
                }
                (entry_len, rest)
            }
            _ => {
                return Err(LinkError::Disconnected(
                    "truncated ATT Read By Type Response".into(),
                ));
            }
        };

        let mut last_decl = start_handle;
        for entry in body.1.chunks_exact(body.0) {
            let [d0, d1, properties, v0, v1, uuid_bytes @ ..] = entry else {
                continue;
            };
            let decl_handle = u16::from_le_bytes([*d0, *d1]);
            let value_handle = u16::from_le_bytes([*v0, *v1]);
            let Some(uuid) = parse_att_uuid(uuid_bytes) else {
                continue;
            };
            chars.push(DiscoveredChar {
                decl_handle,
                properties: *properties,
                uuid,
                value_handle,
            });
            last_decl = decl_handle;
        }

        let Some(next_handle) = last_decl.checked_add(1) else {
            break;
        };
        if next_handle <= start_handle {
            break;
        }
        start_handle = next_handle;
    }

    Ok(chars)
}

async fn find_cccd_handle(
    fd: &AsyncFd<OwnedFd>,
    write_lock: &Mutex<()>,
    start_handle: u16,
    end_handle: u16,
    early_notifs: &mut VecDeque<(u16, Vec<u8>)>,
) -> Result<Option<u16>, LinkError> {
    let cccd_uuid = bt_base_uuid(GATT_CCCD_UUID16);
    let boundary_uuids = [
        bt_base_uuid(GATT_PRIMARY_SVC_UUID16),
        bt_base_uuid(GATT_SECONDARY_SVC_UUID16),
        bt_base_uuid(GATT_CHAR_DECL_UUID16),
    ];

    let mut cur = start_handle;
    while cur <= end_handle {
        let s_le = cur.to_le_bytes();
        let e_le = end_handle.to_le_bytes();
        let req = [ATT_OP_FIND_INFO_REQ, s_le[0], s_le[1], e_le[0], e_le[1]];
        let rsp = att_transaction(fd, write_lock, &req, ATT_OP_FIND_INFO_RSP, early_notifs).await?;
        let (pair_len, body) = match rsp.as_slice() {
            [ATT_OP_ERROR_RSP, _, _, _, ATT_ERR_ATTR_NOT_FOUND, ..] => return Ok(None),
            [ATT_OP_ERROR_RSP, _, _, _, err_code, ..] => {
                return Err(LinkError::Disconnected(format!(
                    "ATT Find Information failed with error 0x{err_code:02x}"
                )));
            }
            [_, fmt, rest @ ..] => {
                let pair_len = match *fmt {
                    0x01 => 4_usize,
                    0x02 => 18_usize,
                    other => {
                        return Err(LinkError::Disconnected(format!(
                            "unsupported ATT Find Information format 0x{other:02x}"
                        )));
                    }
                };
                if rest.len() < pair_len {
                    return Ok(None);
                }
                (pair_len, rest)
            }
            _ => {
                return Err(LinkError::Disconnected(
                    "truncated ATT Find Information Response".into(),
                ));
            }
        };

        let mut last_handle = cur;
        for pair in body.chunks_exact(pair_len) {
            let [h0, h1, uuid_bytes @ ..] = pair else {
                continue;
            };
            let handle = u16::from_le_bytes([*h0, *h1]);
            let Some(uuid) = parse_att_uuid(uuid_bytes) else {
                continue;
            };
            if boundary_uuids.contains(&uuid) {
                return Ok(None);
            }
            if uuid == cccd_uuid {
                return Ok(Some(handle));
            }
            last_handle = handle;
        }

        let Some(next) = last_handle.checked_add(1) else {
            break;
        };
        if next <= cur {
            break;
        }
        cur = next;
    }

    Ok(None)
}

async fn enable_cccd_notifications(
    fd: &AsyncFd<OwnedFd>,
    write_lock: &Mutex<()>,
    chars: &[DiscoveredChar],
    notify_idx: usize,
    notify_char: DiscoveredChar,
    early_notifs: &mut VecDeque<(u16, Vec<u8>)>,
) -> Result<(), LinkError> {
    let desc_start = notify_char.value_handle.checked_add(1).ok_or_else(|| {
        LinkError::Fatal(format!(
            "notify characteristic {} at terminal handle 0xFFFF cannot own a CCCD",
            notify_char.uuid
        ))
    })?;
    let desc_end = chars
        .get(notify_idx.saturating_add(1))
        .map_or(0xFFFF_u16, |next| next.decl_handle.saturating_sub(1));

    let cccd_handle = if desc_start <= desc_end {
        find_cccd_handle(fd, write_lock, desc_start, desc_end, early_notifs).await?
    } else {
        None
    }
    .ok_or_else(|| {
        LinkError::Fatal(format!(
            "CCCD (0x2902) descriptor not found for notify characteristic {}",
            notify_char.uuid
        ))
    })?;

    let cccd_val: u16 = if (notify_char.properties & GATT_CHAR_PROP_NOTIFY) != 0 {
        0x0001
    } else if (notify_char.properties & GATT_CHAR_PROP_INDICATE) != 0 {
        0x0002
    } else {
        0x0001
    };
    let cccd_le = cccd_handle.to_le_bytes();
    let val_le = cccd_val.to_le_bytes();
    let write_req = [
        ATT_OP_WRITE_REQ,
        cccd_le[0],
        cccd_le[1],
        val_le[0],
        val_le[1],
    ];
    let write_rsp =
        att_transaction(fd, write_lock, &write_req, ATT_OP_WRITE_RSP, early_notifs).await?;
    if write_rsp.first().copied() != Some(ATT_OP_WRITE_RSP) {
        return Err(LinkError::Disconnected(format!(
            "failed to enable CCCD notifications on handle 0x{cccd_handle:04x}: {write_rsp:02x?}"
        )));
    }
    Ok(())
}

fn spawn_att_reader(
    reader_fd: Arc<AsyncFd<OwnedFd>>,
    reader_write_lock: Arc<Mutex<()>>,
    notify_handle: u16,
    tx: mpsc::Sender<Vec<u8>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Ok(pdu) = read_att_pdu(&reader_fd).await {
            match pdu.as_slice() {
                [ATT_OP_HANDLE_NOTIFY, lo, hi, payload @ ..] => {
                    let handle = u16::from_le_bytes([*lo, *hi]);
                    if handle == notify_handle && tx.send(payload.to_vec()).await.is_err() {
                        break;
                    }
                }
                [ATT_OP_HANDLE_IND, lo, hi, payload @ ..] => {
                    let handle = u16::from_le_bytes([*lo, *hi]);
                    if write_att_pdu(&reader_fd, &reader_write_lock, &[ATT_OP_HANDLE_CNF])
                        .await
                        .is_err()
                    {
                        break;
                    }
                    if handle == notify_handle && tx.send(payload.to_vec()).await.is_err() {
                        break;
                    }
                }
                [opcode, ..] if is_incoming_att_request(*opcode) => {
                    let err_rsp = [
                        ATT_OP_ERROR_RSP,
                        *opcode,
                        0x00,
                        0x00,
                        ATT_ERR_REQ_NOT_SUPPORTED,
                    ];
                    if write_att_pdu(&reader_fd, &reader_write_lock, &err_rsp)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                _ => {}
            }
        }
    })
}

/// Runs `ATT` `GATT` characteristic discovery, `CCCD` subscription, and notification multiplexing
/// over an already-connected `SOCK_SEQPACKET` file descriptor.
async fn establish_att_session(
    fd: AsyncFd<OwnedFd>,
    write_uuid: Uuid,
    notify_uuid: Uuid,
) -> Result<BleConnected, LinkError> {
    let fd = Arc::new(fd);
    let write_lock = Arc::new(Mutex::new(()));
    let mut early_notifs = VecDeque::new();

    let mut chars = discover_all_characteristics(&fd, &write_lock, &mut early_notifs).await?;
    chars.sort_by_key(|ch| ch.decl_handle);
    let discovered_uuids: Vec<Uuid> = chars.iter().map(|ch| ch.uuid).collect();

    let write_char = chars
        .iter()
        .find(|ch| ch.uuid == write_uuid)
        .copied()
        .ok_or_else(|| missing_characteristic_error("write", write_uuid, &discovered_uuids))?;

    let (notify_idx, notify_char) = chars
        .iter()
        .enumerate()
        .find(|(_, ch)| ch.uuid == notify_uuid)
        .map(|(idx, ch)| (idx, *ch))
        .ok_or_else(|| missing_characteristic_error("notify", notify_uuid, &discovered_uuids))?;

    enable_cccd_notifications(
        &fd,
        &write_lock,
        &chars,
        notify_idx,
        notify_char,
        &mut early_notifs,
    )
    .await?;

    let (tx, rx) = mpsc::channel(128);
    let notify_handle = notify_char.value_handle;
    for (handle, payload) in early_notifs {
        if handle == notify_handle && tx.try_send(payload).is_err() {
            break;
        }
    }

    let reader_task = spawn_att_reader(Arc::clone(&fd), Arc::clone(&write_lock), notify_handle, tx);

    Ok(BleConnected {
        notify_rx: rx,
        peripheral: Arc::new(LinuxAttPeripheral {
            fd: Mutex::new(Some(fd)),
            reader_task: Mutex::new(Some(reader_task)),
            write_handle: write_char.value_handle,
            write_lock,
        }),
    })
}

#[expect(
    unsafe_code,
    reason = "Opens, binds, configures BT_SECURITY, and registers a Linux AF_BLUETOOTH L2CAP socket"
)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn create_bound_l2cap_socket(addr_len: libc::socklen_t) -> Result<AsyncFd<OwnedFd>, io::Error> {
    // SAFETY: Standard Linux `socket()` syscall with validated constants.
    let raw_fd = unsafe {
        libc::socket(
            libc::AF_BLUETOOTH,
            libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            BTPROTO_L2CAP,
        )
    };
    if raw_fd < 0_i32 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw_fd` is a freshly created owned file descriptor.
    let owned_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    let local = SockAddrL2 {
        l2_family: libc::sa_family_t::try_from(libc::AF_BLUETOOTH).map_err(io::Error::other)?,
        l2_psm: 0,
        l2_bdaddr: [0_u8; 6],
        l2_cid: ATT_CID.to_le(),
        l2_bdaddr_type: BDADDR_BREDR,
        _pad: 0,
    };

    // SAFETY: `local` is `#[repr(C)]` matching Linux `struct sockaddr_l2` (14 bytes).
    let bind_rc = unsafe {
        libc::bind(
            owned_fd.as_raw_fd(),
            (&raw const local).cast::<libc::sockaddr>(),
            addr_len,
        )
    };
    if bind_rc < 0_i32 {
        return Err(io::Error::last_os_error());
    }

    let sec = BtSecurity {
        level: BT_SECURITY_LOW,
        key_size: 0,
    };
    let sec_len = libc::socklen_t::try_from(size_of::<BtSecurity>()).map_err(io::Error::other)?;
    // SAFETY: `sec` matches Linux `struct bt_security` (2 bytes).
    let sec_rc = unsafe {
        libc::setsockopt(
            owned_fd.as_raw_fd(),
            SOL_BLUETOOTH,
            BT_SECURITY,
            (&raw const sec).cast::<libc::c_void>(),
            sec_len,
        )
    };
    if sec_rc < 0_i32 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `owned_fd` is non-blocking and exclusively owned by `AsyncFd`.
    Ok(unsafe { AsyncFd::register(owned_fd) }?)
}

#[expect(
    unsafe_code,
    reason = "Polls non-blocking Linux L2CAP socket completion via getsockopt(SO_ERROR) and getpeername"
)]
#[cfg_attr(coverage_nightly, coverage(off))]
async fn wait_l2cap_connected(
    async_fd: AsyncFd<OwnedFd>,
    addr_len: libc::socklen_t,
) -> Result<AsyncFd<OwnedFd>, io::Error> {
    loop {
        let mut guard = async_fd.writable().await?;
        let mut so_err: libc::c_int = 0;
        let mut so_len =
            libc::socklen_t::try_from(size_of::<libc::c_int>()).map_err(io::Error::other)?;
        // SAFETY: `so_err` and `so_len` point to valid `c_int` / `socklen_t` stack storage.
        let rc = unsafe {
            libc::getsockopt(
                async_fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&raw mut so_err).cast::<libc::c_void>(),
                &raw mut so_len,
            )
        };
        if rc < 0_i32 {
            return Err(io::Error::last_os_error());
        }
        if so_err != 0_i32 {
            return Err(io::Error::from_raw_os_error(so_err));
        }

        let mut peer = SockAddrL2 {
            l2_family: 0,
            l2_psm: 0,
            l2_bdaddr: [0_u8; 6],
            l2_cid: 0,
            l2_bdaddr_type: 0,
            _pad: 0,
        };
        let mut peer_len = addr_len;
        // SAFETY: `peer` and `peer_len` point to valid `SockAddrL2` storage.
        let peer_rc = unsafe {
            libc::getpeername(
                async_fd.as_raw_fd(),
                (&raw mut peer).cast::<libc::sockaddr>(),
                &raw mut peer_len,
            )
        };
        if peer_rc == 0_i32 {
            return Ok(async_fd);
        }
        let peer_err = io::Error::last_os_error();
        if peer_err.raw_os_error() == Some(libc::ENOTCONN) {
            guard.clear_ready();
            continue;
        }
        return Err(peer_err);
    }
}

#[expect(
    unsafe_code,
    reason = "Initiates non-blocking Linux L2CAP ATT connect() on AF_BLUETOOTH socket"
)]
#[cfg_attr(coverage_nightly, coverage(off))]
async fn open_l2cap_att_socket_once(
    bdaddr_le: [u8; 6],
    bdaddr_type: u8,
) -> Result<AsyncFd<OwnedFd>, io::Error> {
    let addr_len = libc::socklen_t::try_from(size_of::<SockAddrL2>()).map_err(io::Error::other)?;
    let async_fd = create_bound_l2cap_socket(addr_len)?;

    let remote = SockAddrL2 {
        l2_family: libc::sa_family_t::try_from(libc::AF_BLUETOOTH).map_err(io::Error::other)?,
        l2_psm: 0,
        l2_bdaddr: bdaddr_le,
        l2_cid: ATT_CID.to_le(),
        l2_bdaddr_type: bdaddr_type,
        _pad: 0,
    };

    // SAFETY: `remote` is `#[repr(C)]` matching Linux `struct sockaddr_l2` (14 bytes).
    let conn_rc = unsafe {
        libc::connect(
            async_fd.as_raw_fd(),
            (&raw const remote).cast::<libc::sockaddr>(),
            addr_len,
        )
    };
    if conn_rc == 0_i32 {
        return Ok(async_fd);
    }

    let err = io::Error::last_os_error();
    if !matches!(err.raw_os_error(), Some(libc::EINPROGRESS | libc::EAGAIN)) {
        return Err(err);
    }

    wait_l2cap_connected(async_fd, addr_len).await
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_l2cap_socket(
    bdaddr_le: [u8; 6],
    address_type: Option<AddressType>,
) -> Result<AsyncFd<OwnedFd>, LinkError> {
    let candidates: &[u8] = match address_type {
        Some(AddressType::Public) => &[BDADDR_LE_PUBLIC],
        Some(AddressType::Random) => &[BDADDR_LE_RANDOM],
        None => &[BDADDR_LE_PUBLIC, BDADDR_LE_RANDOM],
    };

    let mut last_err = None;
    for &addr_type in candidates {
        for attempt in 0..L2CAP_RETRY_ATTEMPTS {
            match open_l2cap_att_socket_once(bdaddr_le, addr_type).await {
                Ok(fd) => return Ok(fd),
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                    return Err(LinkError::PermissionDenied(format!(
                        "Linux L2CAP ATT socket denied: {err}"
                    )));
                }
                Err(err)
                    if is_transient_connect_errno(err.raw_os_error())
                        && attempt.saturating_add(1) < L2CAP_RETRY_ATTEMPTS =>
                {
                    tracing::debug!(
                        attempt,
                        error = %err,
                        "Linux L2CAP ATT connect busy during prior teardown; retrying"
                    );
                    last_err = Some(err);
                    tokio::time::sleep(L2CAP_RETRY_DELAY).await;
                }
                Err(err) => {
                    last_err = Some(err);
                    break;
                }
            }
        }
    }

    Err(LinkError::Disconnected(format!(
        "Linux L2CAP ATT connect failed: {}",
        last_err.map_or_else(|| "unknown error".into(), |err| err.to_string())
    )))
}

/// Connects directly to `address` over Linux `AF_BLUETOOTH` `L2CAP` (`ATT_CID = 4`), discovers
/// `write_uuid` and `notify_uuid`, enables `CCCD` notifications, and spawns the `ATT` reader task.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(super) async fn connect_l2cap_att(
    address: &str,
    address_type: Option<AddressType>,
    write_uuid: Uuid,
    notify_uuid: Uuid,
    timeout: Duration,
    cancel: Option<&CancelToken>,
) -> Result<BleConnected, LinkError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(LinkError::Disconnected("BLE connect cancelled".into()));
    }
    let bdaddr_le = parse_bdaddr_le(address)?;

    let cancel_wait = async {
        match cancel {
            Some(tok) => tok.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    let work = async {
        let fd = connect_l2cap_socket(bdaddr_le, address_type).await?;
        tracing::debug!(address = %address, "Linux L2CAP ATT socket connected; discovering characteristics");
        let connected = establish_att_session(fd, write_uuid, notify_uuid).await?;
        tracing::info!(address = %address, "Connected BLE peripheral via direct Linux L2CAP ATT channel");
        Ok(connected)
    };

    tokio::select! {
        biased;
        () = cancel_wait => Err(LinkError::Disconnected("BLE connect cancelled".into())),
        res = tokio::time::timeout(timeout, work) => {
            res.unwrap_or(Err(LinkError::Timeout(timeout)))
        }
    }
}

#[cfg(test)]
mod tests {
    use uuid::uuid;

    use super::*;

    const RAYSID_RX_UUID: Uuid = uuid!("49535343-1e4d-4bd9-ba61-23c647249616");
    const RAYSID_TX_UUID: Uuid = uuid!("49535343-8841-43f4-a8d4-ecbe34729bb3");

    #[expect(
        unsafe_code,
        reason = "Creates AF_UNIX SOCK_SEQPACKET test socketpair and wraps fds in OwnedFd/AsyncFd"
    )]
    fn seqpacket_pair() -> (AsyncFd<OwnedFd>, AsyncFd<OwnedFd>) {
        let mut fds = [-1_i32; 2];
        // SAFETY: `fds` points to a valid 2-element `i32` array; flags set nonblocking + cloexec.
        let rc = unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                0,
                fds.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0_i32, "socketpair failed");
        // SAFETY: `socketpair` succeeded and initialized two owned file descriptors.
        let left = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        // SAFETY: `socketpair` succeeded and initialized two owned file descriptors.
        let right = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        // SAFETY: `OwnedFd` exclusively owns the non-blocking socket descriptor for the lifetime of `AsyncFd`.
        let left_async = unsafe { AsyncFd::register(left) }.expect("AsyncFd left");
        // SAFETY: `OwnedFd` exclusively owns the non-blocking socket descriptor for the lifetime of `AsyncFd`.
        let right_async = unsafe { AsyncFd::register(right) }.expect("AsyncFd right");
        (left_async, right_async)
    }

    #[expect(
        unsafe_code,
        reason = "Sends raw sequenced test packets over AF_UNIX SOCK_SEQPACKET via libc::send"
    )]
    async fn raw_send(fd: &AsyncFd<OwnedFd>, pkt: &[u8]) {
        loop {
            let mut guard = fd.writable().await.expect("writable");
            match guard.try_io(|inner| {
                // SAFETY: valid fd and slice pointer/length.
                let n = unsafe {
                    libc::send(
                        inner.as_raw_fd(),
                        pkt.as_ptr().cast::<libc::c_void>(),
                        pkt.len(),
                        libc::MSG_NOSIGNAL,
                    )
                };
                if n < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            }) {
                Ok(res) => {
                    res.expect("raw_send");
                    return;
                }
                Err(_would_block) => {}
            }
        }
    }

    #[expect(
        unsafe_code,
        reason = "Receives raw sequenced test packets over AF_UNIX SOCK_SEQPACKET via libc::recv"
    )]
    async fn raw_recv(fd: &AsyncFd<OwnedFd>) -> Vec<u8> {
        let mut buf = [0_u8; 517];
        loop {
            let mut guard = fd.readable().await.expect("readable");
            match guard.try_io(|inner| {
                // SAFETY: valid fd and mutable buffer pointer/length.
                let n = unsafe {
                    libc::recv(
                        inner.as_raw_fd(),
                        buf.as_mut_ptr().cast::<libc::c_void>(),
                        buf.len(),
                        0,
                    )
                };
                if n < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(usize::try_from(n).expect("non-negative"))
                }
            }) {
                Ok(res) => {
                    let n = res.expect("raw_recv error");
                    return buf.get(..n).expect("valid slice").to_vec();
                }
                Err(_would_block) => {}
            }
        }
    }

    fn uuid_le_bytes(uuid_val: Uuid) -> [u8; 16] {
        let mut bytes = *uuid_val.as_bytes();
        bytes.reverse();
        bytes
    }

    #[test]
    fn parse_bdaddr_le_reverses_octets_and_rejects_malformed() {
        assert_eq!(
            parse_bdaddr_le("40:84:32:54:09:cf").unwrap(),
            [0xCF, 0x09, 0x54, 0x32, 0x84, 0x40]
        );
        assert_eq!(
            parse_bdaddr_le("52-43-06-E0-14-DC").unwrap(),
            [0xDC, 0x14, 0xE0, 0x06, 0x43, 0x52]
        );
        drop(parse_bdaddr_le("not-a-mac").unwrap_err());
        drop(parse_bdaddr_le("40:84:32:54:09").unwrap_err());
        drop(parse_bdaddr_le("40:84:32:54:09:GG").unwrap_err());
    }

    #[test]
    fn prefers_direct_att_tracks_marked_addresses_case_insensitively() {
        let addr = "40:84:32:AA:BB:ef";
        assert!(!prefers_direct_att(addr));
        mark_prefers_direct_att(addr);
        assert!(prefers_direct_att("40:84:32:aa:bb:EF"));
    }

    #[test]
    fn transient_errno_includes_kernel_le_conn_timeout_and_rn487x_uuids_bypass_bluetoothd() {
        // Linux kernel `HCI_LE_CONN_TIMEOUT` is 2s (`ETIMEDOUT`), which must be retried.
        assert!(is_transient_connect_errno(Some(libc::ETIMEDOUT)));
        assert!(is_transient_connect_errno(Some(libc::ECONNRESET)));
        assert!(is_transient_connect_errno(Some(libc::EHOSTDOWN)));
        assert!(is_transient_connect_errno(Some(libc::EBUSY)));
        assert!(!is_transient_connect_errno(Some(libc::EACCES)));
        assert!(!is_transient_connect_errno(Some(libc::EINVAL)));

        // Microchip ISSC / RN487x Transparent UART characteristics bypass bluetoothd immediately.
        assert!(requires_direct_att_for_uuids(
            RAYSID_TX_UUID,
            RAYSID_RX_UUID
        ));
        let radiacode_write = uuid!("e63215e5-7003-49d8-96b0-b024798fb901");
        let radiacode_notify = uuid!("e63215e6-7003-49d8-96b0-b024798fb901");
        assert!(!requires_direct_att_for_uuids(
            radiacode_write,
            radiacode_notify
        ));
    }

    #[tokio::test]
    async fn establish_att_session_survives_raysid_pipelined_requests_and_streams_io() {
        let (client_fd, peer_fd) = seqpacket_pair();

        let peer_task = tokio::spawn(async move {
            // 1. Simulate RaySID RN4871 firing 0x02 (Exchange MTU) and 0x06 (Find By Type Value)
            //    back-to-back BEFORE waiting for any response.
            raw_send(&peer_fd, &[0x02, 0x9E, 0x00]).await;
            let mut find_req = vec![0x06, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28];
            find_req.extend_from_slice(&uuid_le_bytes(uuid!(
                "49535343-fe7d-4ae5-8fa9-9fafd205e455"
            )));
            raw_send(&peer_fd, &find_req).await;

            // Collect packets until we see both Error Responses AND the client's Read By Type (0x08).
            let mut saw_err_02 = false;
            let mut saw_err_06 = false;
            let first_read_by_type = loop {
                let pkt = raw_recv(&peer_fd).await;
                match pkt.as_slice() {
                    [0x01, 0x02, 0x00, 0x00, 0x06] => saw_err_02 = true,
                    [0x01, 0x06, 0x00, 0x00, 0x06] => saw_err_06 = true,
                    [0x08, 0x01, 0x00, 0xFF, 0xFF, 0x03, 0x28] => break pkt,
                    other => assert_eq!(
                        other,
                        &[0x08, 0x01, 0x00, 0xFF, 0xFF, 0x03, 0x28],
                        "unexpected ATT packet during startup"
                    ),
                }
            };
            assert_eq!(first_read_by_type.first().copied(), Some(0x08));

            // Page 1: 16-bit GAP Device Name characteristic (decl 0x0002, val 0x0003, UUID 0x2A00).
            raw_send(
                &peer_fd,
                &[0x09, 0x07, 0x02, 0x00, 0x02, 0x03, 0x00, 0x00, 0x2A],
            )
            .await;

            // Drain any remaining error responses while waiting for next Read By Type (start 0x0003).
            loop {
                let pkt = raw_recv(&peer_fd).await;
                match pkt.as_slice() {
                    [0x01, 0x02, 0x00, 0x00, 0x06] => saw_err_02 = true,
                    [0x01, 0x06, 0x00, 0x00, 0x06] => saw_err_06 = true,
                    [0x08, 0x03, 0x00, 0xFF, 0xFF, 0x03, 0x28] => break,
                    other => assert_eq!(
                        other,
                        &[0x08, 0x03, 0x00, 0xFF, 0xFF, 0x03, 0x28],
                        "unexpected ATT packet before page 2"
                    ),
                }
            }
            assert!(
                saw_err_02 && saw_err_06,
                "both pipelined requests must be answered"
            );

            // Page 2: two 128-bit RaySID characteristics:
            //   - RX notify: decl 0x0051, props 0x3C, val 0x0052
            //   - TX write:  decl 0x0054, props 0x0C, val 0x0055
            let mut page2 = vec![0x09, 21];
            page2.extend_from_slice(&[0x51, 0x00, 0x3C, 0x52, 0x00]);
            page2.extend_from_slice(&uuid_le_bytes(RAYSID_RX_UUID));
            page2.extend_from_slice(&[0x54, 0x00, 0x0C, 0x55, 0x00]);
            page2.extend_from_slice(&uuid_le_bytes(RAYSID_TX_UUID));
            raw_send(&peer_fd, &page2).await;

            // Page 3: Attribute Not Found (0x0A) terminates characteristic discovery.
            let pkt3 = raw_recv(&peer_fd).await;
            assert_eq!(pkt3, vec![0x08, 0x55, 0x00, 0xFF, 0xFF, 0x03, 0x28]);
            raw_send(&peer_fd, &[0x01, 0x08, 0x55, 0x00, 0x0A]).await;

            // Expect Find Information Request (0x04) on handle 0x0053..=0x0053 for CCCD.
            let find_info = raw_recv(&peer_fd).await;
            assert_eq!(find_info, vec![0x04, 0x53, 0x00, 0x53, 0x00]);
            // Format 0x01 (16-bit UUID): handle 0x0053 -> 0x2902 (CCCD).
            raw_send(&peer_fd, &[0x05, 0x01, 0x53, 0x00, 0x02, 0x29]).await;

            // Expect Write Request (0x12) enabling notifications (0x0001) on 0x0053.
            let write_cccd = raw_recv(&peer_fd).await;
            assert_eq!(write_cccd, vec![0x12, 0x53, 0x00, 0x01, 0x00]);
            raw_send(&peer_fd, &[0x13]).await;

            // 2. Active session: receive Write Command (0x52) on TX value handle 0x0055.
            let write_cmd = raw_recv(&peer_fd).await;
            assert_eq!(write_cmd, vec![0x52, 0x55, 0x00, 0xAA, 0xBB, 0xCC]);

            // Send unrelated notification (handle 0x0003 -> ignored) and matching RX notification (0x0052).
            raw_send(&peer_fd, &[0x1B, 0x03, 0x00, 0x99]).await;
            raw_send(&peer_fd, &[0x1B, 0x52, 0x00, 0x04, 0x17, 0x01, 0x02, 0x1A]).await;

            // Send Indication (0x1D) on 0x0052 -> expect Confirmation (0x1E) + forwarded payload.
            raw_send(&peer_fd, &[0x1D, 0x52, 0x00, 0xDE, 0xAD]).await;
            let confirm = raw_recv(&peer_fd).await;
            assert_eq!(confirm, vec![0x1E]);

            peer_fd
        });

        let mut connected = establish_att_session(client_fd, RAYSID_TX_UUID, RAYSID_RX_UUID)
            .await
            .expect("ATT session setup should succeed");

        connected
            .peripheral
            .write_without_response(&[0xAA, 0xBB, 0xCC])
            .await
            .expect("write_without_response should succeed");

        let notif = tokio::time::timeout(Duration::from_secs(1), connected.notify_rx.recv())
            .await
            .expect("notification timeout")
            .expect("notification stream open");
        assert_eq!(notif, vec![0x04, 0x17, 0x01, 0x02, 0x1A]);

        let indic = tokio::time::timeout(Duration::from_secs(1), connected.notify_rx.recv())
            .await
            .expect("indication timeout")
            .expect("notification stream open");
        assert_eq!(indic, vec![0xDE, 0xAD]);

        let _peer_fd = peer_task.await.expect("peer task");
        connected.peripheral.disconnect().await;
    }

    #[tokio::test]
    async fn establish_att_session_classifies_empty_vs_missing_characteristics() {
        // 1. Zero characteristics -> recoverable Disconnected.
        let (client_empty, peer_empty) = seqpacket_pair();
        tokio::spawn(async move {
            let req = raw_recv(&peer_empty).await;
            assert_eq!(req.first().copied(), Some(0x08));
            raw_send(&peer_empty, &[0x01, 0x08, 0x01, 0x00, 0x0A]).await;
        });
        let empty_err = establish_att_session(client_empty, RAYSID_TX_UUID, RAYSID_RX_UUID)
            .await
            .expect_err("zero characteristics should fail");
        assert!(empty_err.is_recoverable());

        // 2. Non-empty characteristics lacking TX_UUID -> unrecoverable Fatal.
        let (client_other, peer_other) = seqpacket_pair();
        tokio::spawn(async move {
            let req1 = raw_recv(&peer_other).await;
            assert_eq!(req1.first().copied(), Some(0x08));
            raw_send(
                &peer_other,
                &[0x09, 0x07, 0x02, 0x00, 0x02, 0x03, 0x00, 0x00, 0x2A],
            )
            .await;
            let req2 = raw_recv(&peer_other).await;
            assert_eq!(req2.first().copied(), Some(0x08));
            raw_send(&peer_other, &[0x01, 0x08, 0x03, 0x00, 0x0A]).await;
        });
        let fatal_err = establish_att_session(client_other, RAYSID_TX_UUID, RAYSID_RX_UUID)
            .await
            .expect_err("missing TX characteristic should fail");
        assert!(!fatal_err.is_recoverable());
    }
}
