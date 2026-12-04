use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use milim_storage::EncryptedStore;
use milim_tools::atomic_write;

use crate::auth::constant_time_eq;

const PAIRING_TTL_SECS: u64 = 10 * 60;
const PAIRING_REQUEST_TTL_SECS: u64 = 2 * 60;
const MAX_PENDING_PAIRING_REQUESTS: usize = 5;
const MAX_DEVICE_NAME_CHARS: usize = 60;
/// `last_seen_at` is informational, so authenticated requests refresh it at
/// most this often instead of taking the write lock on every request.
const LAST_SEEN_REFRESH_SECS: u64 = 60;

#[derive(Clone)]
pub struct MobileCompanionBridge {
    inner: Arc<RwLock<MobileCompanionInner>>,
    persistence_path: Option<Arc<PathBuf>>,
    persistence_encryption: Option<EncryptedStore>,
}

impl Default for MobileCompanionBridge {
    fn default() -> Self {
        Self {
            inner: Arc::new(RwLock::new(MobileCompanionInner::default())),
            persistence_path: None,
            persistence_encryption: None,
        }
    }
}

#[derive(Default)]
struct MobileCompanionInner {
    enabled: bool,
    pairing: Option<MobilePairing>,
    pairing_requests: Vec<MobilePairingRequest>,
    devices: Vec<MobileDevice>,
}

#[derive(Default, Deserialize, Serialize)]
struct MobileCompanionPersisted {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    devices: Vec<MobileDevice>,
}

#[derive(Clone, Debug)]
struct MobilePairing {
    id: String,
    secret: String,
    expires_at: u64,
}

#[derive(Clone, Debug)]
struct MobilePairingRequest {
    id: String,
    key: String,
    device_name: String,
    platform: String,
    created_at: u64,
    expires_at: u64,
    state: MobilePairingRequestState,
}

#[derive(Clone, Debug)]
enum MobilePairingRequestState {
    Pending,
    Approved,
    Denied,
    Claimed(MobilePairResponse),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct MobileDevice {
    id: String,
    name: String,
    key: String,
    paired_at: u64,
    last_seen_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MobileCompanionStatus {
    pub enabled: bool,
    pub pairing: Option<MobilePairingInfo>,
    pub pairing_requests: Vec<MobilePairingRequestInfo>,
    pub devices: Vec<MobileDeviceInfo>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MobilePairingInfo {
    pub id: String,
    pub expires_at: u64,
    pub path: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MobilePairingRequestInfo {
    pub id: String,
    pub device_name: String,
    pub platform: String,
    pub created_at: u64,
    pub expires_at: u64,
    pub status: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MobilePairingRequestCreate {
    pub device_name: Option<String>,
    pub platform: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MobilePairingRequestCreated {
    pub request_id: String,
    pub request_key: String,
    pub expires_at: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct MobilePairingRequestView {
    pub request_id: String,
    pub status: String,
    pub expires_at: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MobilePairingRequestDecision {
    pub approved: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct MobileDeviceInfo {
    pub id: String,
    pub name: String,
    pub key_prefix: String,
    pub paired_at: u64,
    pub last_seen_at: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MobilePairRequest {
    pub pair_id: String,
    pub secret: String,
    pub device_name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MobilePairResponse {
    pub device_id: String,
    pub device_key: String,
    pub device_name: String,
}

impl MobileCompanionBridge {
    pub fn persistent(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let inner = match MobileCompanionInner::load_persisted(&path) {
            Ok(inner) => inner,
            Err(err) => {
                tracing::warn!(
                    target: "milim_desktop::server",
                    "mobile companion persistence unavailable: {err}"
                );
                MobileCompanionInner::default()
            }
        };
        Self {
            inner: Arc::new(RwLock::new(inner)),
            persistence_path: Some(Arc::new(path)),
            persistence_encryption: None,
        }
    }

    pub fn persistent_encrypted(
        path: impl Into<PathBuf>,
        encryption: EncryptedStore,
    ) -> Result<Self, String> {
        let path = path.into();
        let inner = MobileCompanionInner::load_encrypted(&path, &encryption)?;
        Ok(Self {
            inner: Arc::new(RwLock::new(inner)),
            persistence_path: Some(Arc::new(path)),
            persistence_encryption: Some(encryption),
        })
    }

    pub fn status(&self, now: u64) -> MobileCompanionStatus {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        inner.expire_pairing(now);
        inner.expire_pairing_requests(now);
        inner.status()
    }

    pub fn set_enabled(&self, enabled: bool, now: u64) -> MobileCompanionStatus {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        inner.enabled = enabled;
        if !enabled {
            inner.pairing = None;
            inner.pairing_requests.clear();
        }
        inner.expire_pairing(now);
        inner.expire_pairing_requests(now);
        self.persist_inner(&inner);
        inner.status()
    }

    pub fn start_pairing(&self, now: u64) -> Result<MobilePairingInfo, String> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if !inner.enabled {
            return Err("mobile companion is disabled".to_string());
        }
        let pairing = MobilePairing {
            id: format!("pair-{}", short_id()),
            secret: secret_key("pair"),
            expires_at: now.saturating_add(PAIRING_TTL_SECS),
        };
        let info = pairing.info();
        inner.pairing = Some(pairing);
        Ok(info)
    }

    pub fn start_pairing_request(
        &self,
        req: MobilePairingRequestCreate,
        now: u64,
    ) -> Result<MobilePairingRequestCreated, String> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if !inner.enabled {
            return Err("mobile companion is disabled".to_string());
        }
        inner.expire_pairing_requests(now);
        if inner
            .pairing_requests
            .iter()
            .filter(|request| matches!(&request.state, MobilePairingRequestState::Pending))
            .count()
            >= MAX_PENDING_PAIRING_REQUESTS
        {
            return Err("too many pairing requests are waiting for approval".to_string());
        }
        let id = format!("request-{}", short_id());
        let key = secret_key("request");
        let expires_at = now.saturating_add(PAIRING_REQUEST_TTL_SECS);
        inner.pairing_requests.push(MobilePairingRequest {
            id: id.clone(),
            key: key.clone(),
            device_name: clean_device_name(req.device_name.as_deref().unwrap_or("Phone")),
            platform: clean_device_platform(req.platform.as_deref()),
            created_at: now,
            expires_at,
            state: MobilePairingRequestState::Pending,
        });
        Ok(MobilePairingRequestCreated {
            request_id: id,
            request_key: key,
            expires_at,
        })
    }

    pub fn pairing_request_status(
        &self,
        id: &str,
        key: &str,
        now: u64,
    ) -> Result<MobilePairingRequestView, String> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if !inner.enabled {
            return Err("mobile companion is disabled".to_string());
        }
        inner.expire_pairing_requests(now);
        let request = inner
            .pairing_requests
            .iter()
            .find(|request| request.id == id && constant_time_eq(&request.key, key))
            .ok_or_else(|| "pairing request expired or missing".to_string())?;
        Ok(request.view())
    }

    pub fn decide_pairing_request(
        &self,
        id: &str,
        decision: MobilePairingRequestDecision,
        now: u64,
    ) -> Result<MobileCompanionStatus, String> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if !inner.enabled {
            return Err("mobile companion is disabled".to_string());
        }
        inner.expire_pairing_requests(now);
        let request = inner
            .pairing_requests
            .iter_mut()
            .find(|request| request.id == id)
            .ok_or_else(|| "pairing request expired or missing".to_string())?;
        match request.state.clone() {
            MobilePairingRequestState::Pending => {
                request.state = if decision.approved {
                    MobilePairingRequestState::Approved
                } else {
                    MobilePairingRequestState::Denied
                };
            }
            MobilePairingRequestState::Approved if decision.approved => {}
            MobilePairingRequestState::Denied if !decision.approved => {}
            _ => return Err("pairing request was already resolved".to_string()),
        }
        Ok(inner.status())
    }

    pub fn claim_pairing_request(
        &self,
        id: &str,
        key: &str,
        now: u64,
        user_agent: Option<&str>,
    ) -> Result<MobilePairResponse, String> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if !inner.enabled {
            return Err("mobile companion is disabled".to_string());
        }
        inner.expire_pairing_requests(now);
        let index = inner
            .pairing_requests
            .iter()
            .position(|request| request.id == id && constant_time_eq(&request.key, key))
            .ok_or_else(|| "pairing request expired or missing".to_string())?;
        match inner.pairing_requests[index].state.clone() {
            MobilePairingRequestState::Pending => {
                Err("pairing request is waiting for desktop approval".to_string())
            }
            MobilePairingRequestState::Denied => Err("pairing request was denied".to_string()),
            MobilePairingRequestState::Claimed(response) => Ok(response),
            MobilePairingRequestState::Approved => {
                let name = inner.pairing_requests[index].device_name.clone();
                let response = inner.add_device(name, now, user_agent);
                inner.pairing_requests[index].state =
                    MobilePairingRequestState::Claimed(response.clone());
                self.persist_inner(&inner);
                Ok(response)
            }
        }
    }

    pub fn cancel_pairing_request(&self, id: &str, key: &str, now: u64) -> Result<(), String> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        inner.expire_pairing_requests(now);
        let index = inner
            .pairing_requests
            .iter()
            .position(|request| request.id == id && constant_time_eq(&request.key, key))
            .ok_or_else(|| "pairing request expired or missing".to_string())?;
        if matches!(
            &inner.pairing_requests[index].state,
            MobilePairingRequestState::Claimed(_)
        ) {
            return Err("paired device requests cannot be cancelled".to_string());
        }
        inner.pairing_requests.remove(index);
        Ok(())
    }

    pub fn pair_device(
        &self,
        req: MobilePairRequest,
        now: u64,
        user_agent: Option<&str>,
    ) -> Result<MobilePairResponse, String> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if !inner.enabled {
            return Err("mobile companion is disabled".to_string());
        }
        inner.expire_pairing(now);
        let pairing = inner
            .pairing
            .take()
            .ok_or_else(|| "pairing session expired or missing".to_string())?;
        if pairing.id != req.pair_id || !constant_time_eq(&pairing.secret, &req.secret) {
            inner.pairing = Some(pairing);
            return Err("invalid pairing token".to_string());
        }

        let name = req.device_name.unwrap_or_default();
        let response = inner.add_device(name, now, user_agent);
        self.persist_inner(&inner);
        Ok(response)
    }

    /// Revoke a paired device. Its key stops working at once, whatever
    /// this returns.
    ///
    /// An error means the revocation could not be saved: the saved state
    /// still lists the device, so its key would work again after a restart.
    /// Revoking the same device again retries the save.
    pub fn revoke_device(&self, id: &str, now: u64) -> Result<MobileCompanionStatus, String> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        inner.devices.retain(|device| device.id != id);
        inner.expire_pairing(now);
        inner.expire_pairing_requests(now);
        if let Err(err) = self.try_persist_inner(&inner) {
            tracing::error!(
                target: "milim_desktop::server",
                device_id = id,
                "mobile device revocation could not be saved: {err}"
            );
            return Err(err);
        }
        Ok(inner.status())
    }

    pub fn authenticate_device(&self, key: &str, now: u64) -> Option<MobileDeviceInfo> {
        {
            let inner = self.inner.read().unwrap_or_else(PoisonError::into_inner);
            if !inner.enabled {
                return None;
            }
            let device = inner
                .devices
                .iter()
                .find(|device| constant_time_eq(&device.key, key))?;
            if device
                .last_seen_at
                .is_some_and(|seen| now.saturating_sub(seen) < LAST_SEEN_REFRESH_SECS)
            {
                return Some(device.info());
            }
        }
        // Re-check under the write lock: the device may have been revoked or
        // the companion disabled between the two lock acquisitions.
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if !inner.enabled {
            return None;
        }
        let device = inner
            .devices
            .iter_mut()
            .find(|device| constant_time_eq(&device.key, key))?;
        device.last_seen_at = Some(now);
        Some(device.info())
    }

    fn persist_inner(&self, inner: &MobileCompanionInner) {
        if let Err(err) = self.try_persist_inner(inner) {
            tracing::warn!(
                target: "milim_desktop::server",
                "mobile companion persistence write failed: {err}"
            );
        }
    }

    fn try_persist_inner(&self, inner: &MobileCompanionInner) -> Result<(), String> {
        let Some(path) = self.persistence_path.as_deref() else {
            return Ok(());
        };
        write_mobile_companion_persistence(
            path,
            &inner.persisted(),
            self.persistence_encryption.as_ref(),
        )
    }
}

impl MobileCompanionInner {
    fn load_persisted(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let data =
            fs::read(path).map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let persisted: MobileCompanionPersisted = serde_json::from_slice(&data)
            .map_err(|err| format!("failed to parse {}: {err}", path.display()))?;
        Ok(Self {
            enabled: persisted.enabled,
            devices: persisted.devices,
            ..Self::default()
        })
    }

    fn load_encrypted(path: &Path, encryption: &EncryptedStore) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let encrypted =
            fs::read(path).map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let data = encryption
            .decrypt(&encrypted)
            .map_err(|err| format!("failed to decrypt {}: {err}", path.display()))?;
        let persisted = parse_mobile_companion_persistence(&data)
            .map_err(|err| format!("failed to parse {}: {err}", path.display()))?;
        Ok(Self {
            enabled: persisted.enabled,
            devices: persisted.devices,
            ..Self::default()
        })
    }

    fn persisted(&self) -> MobileCompanionPersisted {
        MobileCompanionPersisted {
            enabled: self.enabled,
            devices: self.devices.clone(),
        }
    }

    fn status(&self) -> MobileCompanionStatus {
        MobileCompanionStatus {
            enabled: self.enabled,
            pairing: self.pairing.as_ref().map(MobilePairing::info),
            pairing_requests: self
                .pairing_requests
                .iter()
                .map(MobilePairingRequest::info)
                .collect(),
            devices: self.devices.iter().map(MobileDevice::info).collect(),
        }
    }

    fn expire_pairing(&mut self, now: u64) {
        if self
            .pairing
            .as_ref()
            .is_some_and(|pairing| pairing.expires_at <= now)
        {
            self.pairing = None;
        }
    }

    fn expire_pairing_requests(&mut self, now: u64) {
        self.pairing_requests
            .retain(|request| request.expires_at > now);
    }

    fn add_device(
        &mut self,
        requested_name: String,
        now: u64,
        user_agent: Option<&str>,
    ) -> MobilePairResponse {
        let fallback = user_agent
            .and_then(|value| value.split_whitespace().next())
            .unwrap_or("Phone");
        let name = clean_device_name(if requested_name.trim().is_empty() {
            fallback
        } else {
            &requested_name
        });
        let device = MobileDevice {
            id: format!("device-{}", short_id()),
            name,
            key: secret_key("mobile"),
            paired_at: now,
            last_seen_at: Some(now),
        };
        let response = MobilePairResponse {
            device_id: device.id.clone(),
            device_key: device.key.clone(),
            device_name: device.name.clone(),
        };
        self.devices.push(device);
        response
    }
}

impl MobilePairing {
    fn info(&self) -> MobilePairingInfo {
        MobilePairingInfo {
            id: self.id.clone(),
            expires_at: self.expires_at,
            path: format!("/mobile?pair_id={}&secret={}", self.id, self.secret),
        }
    }
}

impl MobilePairingRequest {
    fn status(&self) -> &'static str {
        match &self.state {
            MobilePairingRequestState::Pending => "pending",
            MobilePairingRequestState::Approved => "approved",
            MobilePairingRequestState::Denied => "denied",
            MobilePairingRequestState::Claimed(_) => "paired",
        }
    }

    fn info(&self) -> MobilePairingRequestInfo {
        MobilePairingRequestInfo {
            id: self.id.clone(),
            device_name: self.device_name.clone(),
            platform: self.platform.clone(),
            created_at: self.created_at,
            expires_at: self.expires_at,
            status: self.status().to_string(),
        }
    }

    fn view(&self) -> MobilePairingRequestView {
        MobilePairingRequestView {
            request_id: self.id.clone(),
            status: self.status().to_string(),
            expires_at: self.expires_at,
        }
    }
}

impl MobileDevice {
    fn info(&self) -> MobileDeviceInfo {
        MobileDeviceInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            key_prefix: self.key.chars().take(14).collect(),
            paired_at: self.paired_at,
            last_seen_at: self.last_seen_at,
        }
    }
}

fn short_id() -> String {
    Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn secret_key(prefix: &str) -> String {
    format!(
        "{prefix}-{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

fn clean_device_name(input: &str) -> String {
    let trimmed = clean_limited(input, MAX_DEVICE_NAME_CHARS);
    if trimmed.is_empty() {
        return "Phone".to_string();
    }
    trimmed
}

fn clean_device_platform(input: Option<&str>) -> String {
    match input
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "android" => "android".to_string(),
        "ios" => "ios".to_string(),
        _ => "mobile".to_string(),
    }
}

fn clean_limited(input: &str, max_chars: usize) -> String {
    input
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

pub fn validate_mobile_companion_persistence(data: &[u8]) -> Result<(), String> {
    parse_mobile_companion_persistence(data).map(|_| ())
}

fn parse_mobile_companion_persistence(data: &[u8]) -> Result<MobileCompanionPersisted, String> {
    let value: serde_json::Value =
        serde_json::from_slice(data).map_err(|error| error.to_string())?;
    if !value.is_object() {
        return Err("expected a JSON object".into());
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn write_mobile_companion_persistence(
    path: &Path,
    persisted: &MobileCompanionPersisted,
    encryption: Option<&EncryptedStore>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    let data = serde_json::to_vec_pretty(persisted)
        .map_err(|err| format!("failed to encode mobile companion state: {err}"))?;
    if let Some(encryption) = encryption {
        let data = encryption
            .encrypt(&data)
            .map_err(|err| format!("failed to encrypt mobile companion state: {err}"))?;
        return atomic_write(path, &data)
            .map_err(|err| format!("failed to write {}: {err}", path.display()));
    }
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, data).map_err(|err| format!("failed to write {}: {err}", temp.display()))?;
    match fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(err) if path.exists() && err.kind() == std::io::ErrorKind::AlreadyExists => {
            fs::remove_file(path)
                .map_err(|err| format!("failed to replace {}: {err}", path.display()))?;
            fs::rename(&temp, path).map_err(|err| {
                format!(
                    "failed to move {} to {} after replace: {err}",
                    temp.display(),
                    path.display()
                )
            })
        }
        Err(err) => Err(format!(
            "failed to move {} to {}: {err}",
            temp.display(),
            path.display()
        )),
    }
}

/// Domain-separation labels for the `POST /mobile/hello` host-verification
/// handshake. The phone derives the same values, so changing either breaks
/// every existing pairing.
const HELLO_KEY_ID_LABEL: &str = "milim-hello-key-id-v1";
const HELLO_PROOF_LABEL: &str = "milim-hello-v1";
const HELLO_KEY_ID_HEX_CHARS: usize = 64;
const HELLO_MIN_NONCE_HEX_CHARS: usize = 32;
const HELLO_MAX_NONCE_HEX_CHARS: usize = 128;

#[derive(Clone, Debug, Deserialize)]
pub struct MobileHelloRequest {
    pub key_id: String,
    pub client_nonce: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MobileHelloResponse {
    pub host_id: String,
    pub server_nonce: String,
    pub proof: String,
}

impl MobileCompanionBridge {
    /// Prove to a paired phone that this desktop holds its device key, before
    /// the phone sends that key anywhere.
    ///
    /// The phone names its key by `key_id` and supplies a fresh nonce; the
    /// proof is an HMAC under the device key over the host ID and both nonces.
    /// An unknown or revoked key ID, or a disabled companion, is answered with
    /// a proof under a throwaway random key, so the response has the same
    /// shape and cost either way and cannot be used to enumerate devices.
    pub fn hello(
        &self,
        host_id: &str,
        req: &MobileHelloRequest,
    ) -> Result<MobileHelloResponse, String> {
        if req.key_id.len() != HELLO_KEY_ID_HEX_CHARS || !is_lower_hex(&req.key_id) {
            return Err("key_id must be 64 lowercase hex characters".to_string());
        }
        if !(HELLO_MIN_NONCE_HEX_CHARS..=HELLO_MAX_NONCE_HEX_CHARS)
            .contains(&req.client_nonce.len())
            || !is_lower_hex(&req.client_nonce)
        {
            return Err("client_nonce must be 32 to 128 lowercase hex characters".to_string());
        }
        let server_nonce = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut key = secret_key("decoy");
        {
            let inner = self.inner.read().unwrap_or_else(PoisonError::into_inner);
            // Every device is examined on every request: no early exit.
            for device in &inner.devices {
                let matches = constant_time_eq(&hello_key_id(&device.key), &req.key_id);
                if matches && inner.enabled {
                    key.clone_from(&device.key);
                }
            }
        }
        Ok(MobileHelloResponse {
            proof: hello_proof(&key, host_id, &req.key_id, &req.client_nonce, &server_nonce),
            host_id: host_id.to_string(),
            server_nonce,
        })
    }
}

/// Public identifier of a device key: it selects the key without revealing it.
fn hello_key_id(device_key: &str) -> String {
    lower_hex(&hmac_sha256(
        device_key.as_bytes(),
        HELLO_KEY_ID_LABEL.as_bytes(),
    ))
}

fn hello_proof(
    device_key: &str,
    host_id: &str,
    key_id: &str,
    client_nonce: &str,
    server_nonce: &str,
) -> String {
    // The key ID and nonces are hex, so newline-joined fields are unambiguous.
    let message =
        format!("{HELLO_PROOF_LABEL}\n{host_id}\n{key_id}\n{client_nonce}\n{server_nonce}");
    lower_hex(&hmac_sha256(device_key.as_bytes(), message.as_bytes()))
}

/// HMAC-SHA256 (RFC 2104) over the workspace `sha2` dependency.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};

    const BLOCK_BYTES: usize = 64;
    let mut block = [0u8; BLOCK_BYTES];
    if key.len() > BLOCK_BYTES {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn lower_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_persistence_path(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}.json", std::process::id()))
    }

    #[test]
    fn mobile_companion_persists_enabled_devices_and_revokes() {
        let path = unique_persistence_path("milim-mobile-companion");
        let bridge = MobileCompanionBridge::persistent(path.clone());
        assert!(!bridge.status(1).enabled);

        bridge.set_enabled(true, 2);
        let pairing = bridge.start_pairing(3).unwrap();
        let secret = pairing.path.split("secret=").nth(1).unwrap().to_string();
        let paired = bridge
            .pair_device(
                MobilePairRequest {
                    pair_id: pairing.id,
                    secret,
                    device_name: Some("Pixel QA".to_string()),
                },
                4,
                None,
            )
            .unwrap();

        let reloaded = MobileCompanionBridge::persistent(path.clone());
        let status = reloaded.status(5);
        assert!(status.enabled);
        assert_eq!(status.devices.len(), 1);
        assert_eq!(status.devices[0].id, paired.device_id);
        assert!(reloaded
            .authenticate_device(&paired.device_key, 6)
            .is_some());

        reloaded.set_enabled(false, 7);
        let disabled = MobileCompanionBridge::persistent(path.clone());
        assert!(!disabled.status(8).enabled);
        assert!(disabled
            .authenticate_device(&paired.device_key, 9)
            .is_none());

        disabled.set_enabled(true, 10);
        assert!(disabled
            .authenticate_device(&paired.device_key, 11)
            .is_some());
        disabled.revoke_device(&paired.device_id, 12).unwrap();

        let revoked = MobileCompanionBridge::persistent(path.clone());
        assert!(revoked.status(13).devices.is_empty());

        let _ = fs::remove_file(path);
    }

    #[test]
    fn device_authentication_throttles_last_seen_updates() {
        let bridge = MobileCompanionBridge::default();
        bridge.set_enabled(true, 1);
        let pairing = bridge.start_pairing(1).unwrap();
        let secret = pairing.path.split("secret=").nth(1).unwrap().to_string();
        let paired = bridge
            .pair_device(
                MobilePairRequest {
                    pair_id: pairing.id,
                    secret,
                    device_name: Some("Pixel QA".to_string()),
                },
                100,
                None,
            )
            .unwrap();
        let last_seen = |bridge: &MobileCompanionBridge| bridge.status(100).devices[0].last_seen_at;

        let seen = bridge.authenticate_device(&paired.device_key, 120).unwrap();
        assert_eq!(seen.last_seen_at, Some(100));
        assert_eq!(last_seen(&bridge), Some(100));

        let seen = bridge
            .authenticate_device(&paired.device_key, 100 + LAST_SEEN_REFRESH_SECS)
            .unwrap();
        assert_eq!(seen.last_seen_at, Some(100 + LAST_SEEN_REFRESH_SECS));
        assert_eq!(last_seen(&bridge), Some(100 + LAST_SEEN_REFRESH_SECS));

        let mut wrong = paired.device_key.clone();
        wrong.pop();
        wrong.push('x');
        assert!(bridge.authenticate_device(&wrong, 500).is_none());
        assert!(bridge.authenticate_device("", 500).is_none());
    }

    #[test]
    fn encrypted_mobile_companion_reloads_device_credentials() {
        let path = unique_persistence_path("milim-mobile-companion-encrypted");
        let encryption = EncryptedStore::from_key(&[8_u8; 32]);
        let bridge =
            MobileCompanionBridge::persistent_encrypted(path.clone(), encryption.clone()).unwrap();
        bridge.set_enabled(true, 2);
        let pairing = bridge.start_pairing(3).unwrap();
        let secret = pairing.path.split("secret=").nth(1).unwrap().to_string();
        let paired = bridge
            .pair_device(
                MobilePairRequest {
                    pair_id: pairing.id,
                    secret,
                    device_name: Some("Encrypted phone".to_string()),
                },
                4,
                None,
            )
            .unwrap();
        let persisted = fs::read(&path).unwrap();
        assert!(!persisted
            .windows(paired.device_key.len())
            .any(|window| window == paired.device_key.as_bytes()));

        let reloaded =
            MobileCompanionBridge::persistent_encrypted(path.clone(), encryption).unwrap();
        assert!(reloaded
            .authenticate_device(&paired.device_key, 5)
            .is_some());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn mobile_companion_pairing_claims_and_device_credentials_are_isolated_per_host() {
        let host_a = MobileCompanionBridge::default();
        let host_b = MobileCompanionBridge::default();
        host_a.set_enabled(true, 1);
        host_b.set_enabled(true, 1);

        let pairing_a = host_a.start_pairing(2).unwrap();
        let pairing_b = host_b.start_pairing(2).unwrap();
        let secret_a = pairing_a.path.split("secret=").nth(1).unwrap().to_string();
        let secret_b = pairing_b.path.split("secret=").nth(1).unwrap().to_string();

        let cross_pair = host_b.pair_device(
            MobilePairRequest {
                pair_id: pairing_a.id.clone(),
                secret: secret_a.clone(),
                device_name: Some("Wrong host".to_string()),
            },
            3,
            None,
        );
        assert_eq!(cross_pair.unwrap_err(), "invalid pairing token");

        let paired_a = host_a
            .pair_device(
                MobilePairRequest {
                    pair_id: pairing_a.id,
                    secret: secret_a,
                    device_name: Some("Phone A".to_string()),
                },
                4,
                None,
            )
            .unwrap();
        let paired_b = host_b
            .pair_device(
                MobilePairRequest {
                    pair_id: pairing_b.id,
                    secret: secret_b,
                    device_name: Some("Phone B".to_string()),
                },
                4,
                None,
            )
            .unwrap();

        assert!(host_a
            .authenticate_device(&paired_a.device_key, 5)
            .is_some());
        assert!(host_a
            .authenticate_device(&paired_b.device_key, 5)
            .is_none());
        assert!(host_b
            .authenticate_device(&paired_b.device_key, 5)
            .is_some());
        assert!(host_b
            .authenticate_device(&paired_a.device_key, 5)
            .is_none());

        let replay = host_a.pair_device(
            MobilePairRequest {
                pair_id: "consumed".to_string(),
                secret: "consumed".to_string(),
                device_name: None,
            },
            6,
            None,
        );
        assert_eq!(replay.unwrap_err(), "pairing session expired or missing");

        host_a.revoke_device(&paired_a.device_id, 7).unwrap();
        assert!(host_a
            .authenticate_device(&paired_a.device_key, 8)
            .is_none());
        assert!(host_b
            .authenticate_device(&paired_b.device_key, 8)
            .is_some());
    }

    #[test]
    fn mobile_pairing_requests_require_desktop_approval_and_claim_once() {
        let bridge = MobileCompanionBridge::default();
        bridge.set_enabled(true, 1);
        let request = bridge
            .start_pairing_request(
                MobilePairingRequestCreate {
                    device_name: Some("Android controller".to_string()),
                    platform: Some("android".to_string()),
                },
                2,
            )
            .unwrap();

        assert!(bridge
            .pairing_request_status(&request.request_id, "wrong-key", 3)
            .is_err());
        assert_eq!(
            bridge
                .pairing_request_status(&request.request_id, &request.request_key, 3)
                .unwrap()
                .status,
            "pending"
        );
        let desktop = bridge.status(3);
        assert_eq!(desktop.pairing_requests.len(), 1);
        assert_eq!(
            desktop.pairing_requests[0].device_name,
            "Android controller"
        );
        assert_eq!(desktop.pairing_requests[0].platform, "android");

        bridge
            .decide_pairing_request(
                &request.request_id,
                MobilePairingRequestDecision { approved: true },
                4,
            )
            .unwrap();
        assert_eq!(
            bridge
                .pairing_request_status(&request.request_id, &request.request_key, 4)
                .unwrap()
                .status,
            "approved"
        );

        let paired = bridge
            .claim_pairing_request(&request.request_id, &request.request_key, 5, None)
            .unwrap();
        let replay = bridge
            .claim_pairing_request(&request.request_id, &request.request_key, 6, None)
            .unwrap();
        assert_eq!(replay.device_id, paired.device_id);
        assert_eq!(replay.device_key, paired.device_key);
        assert!(bridge.authenticate_device(&paired.device_key, 7).is_some());
        assert_eq!(bridge.status(7).devices.len(), 1);
    }

    #[test]
    fn denied_cancelled_and_expired_mobile_pairing_requests_cannot_pair() {
        let bridge = MobileCompanionBridge::default();
        bridge.set_enabled(true, 1);
        let denied = bridge
            .start_pairing_request(
                MobilePairingRequestCreate {
                    device_name: Some("Unknown phone".to_string()),
                    platform: Some("unexpected".to_string()),
                },
                2,
            )
            .unwrap();
        bridge
            .decide_pairing_request(
                &denied.request_id,
                MobilePairingRequestDecision { approved: false },
                3,
            )
            .unwrap();
        assert_eq!(
            bridge
                .pairing_request_status(&denied.request_id, &denied.request_key, 3)
                .unwrap()
                .status,
            "denied"
        );
        assert!(bridge
            .claim_pairing_request(&denied.request_id, &denied.request_key, 3, None)
            .is_err());

        let cancelled = bridge
            .start_pairing_request(
                MobilePairingRequestCreate {
                    device_name: None,
                    platform: Some("ios".to_string()),
                },
                4,
            )
            .unwrap();
        bridge
            .cancel_pairing_request(&cancelled.request_id, &cancelled.request_key, 5)
            .unwrap();
        assert!(bridge
            .pairing_request_status(&cancelled.request_id, &cancelled.request_key, 5)
            .is_err());

        let expired = bridge
            .start_pairing_request(
                MobilePairingRequestCreate {
                    device_name: None,
                    platform: None,
                },
                6,
            )
            .unwrap();
        assert!(bridge
            .pairing_request_status(
                &expired.request_id,
                &expired.request_key,
                6 + PAIRING_REQUEST_TTL_SECS,
            )
            .is_err());
    }

    #[test]
    fn revocation_that_cannot_be_saved_is_reported_and_can_be_retried() {
        let path = unique_persistence_path("milim-mobile-revoke-unsaved");
        let bridge = MobileCompanionBridge::persistent(path.clone());
        bridge.set_enabled(true, 1);
        let pairing = bridge.start_pairing(2).unwrap();
        let secret = pairing.path.split("secret=").nth(1).unwrap().to_string();
        let paired = bridge
            .pair_device(
                MobilePairRequest {
                    pair_id: pairing.id,
                    secret,
                    device_name: Some("Lost phone".to_string()),
                },
                3,
                None,
            )
            .unwrap();

        // Saving writes a temporary file first; a directory in its place
        // makes every save fail and leaves the saved state as it was.
        let blocker = path.with_extension("json.tmp");
        fs::create_dir_all(&blocker).unwrap();
        let error = bridge.revoke_device(&paired.device_id, 4).unwrap_err();
        assert!(error.contains("failed to write"), "{error}");
        assert!(
            bridge.authenticate_device(&paired.device_key, 5).is_none(),
            "the device is still cut off for this session"
        );
        assert!(
            MobileCompanionBridge::persistent(path.clone())
                .authenticate_device(&paired.device_key, 6)
                .is_some(),
            "the saved state still pairs the device, which is why the caller must be told"
        );

        // Revoking again saves it, even though the device is already gone
        // from memory.
        fs::remove_dir(&blocker).unwrap();
        let status = bridge.revoke_device(&paired.device_id, 7).unwrap();
        assert!(status.devices.is_empty());
        assert!(MobileCompanionBridge::persistent(path.clone())
            .authenticate_device(&paired.device_key, 8)
            .is_none());
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod hello_tests {
    use super::*;

    fn paired_bridge() -> (MobileCompanionBridge, MobilePairResponse) {
        let bridge = MobileCompanionBridge::default();
        bridge.set_enabled(true, 10);
        let pairing = bridge.start_pairing(10).unwrap();
        let secret = pairing.path.split("secret=").nth(1).unwrap().to_string();
        let paired = bridge
            .pair_device(
                MobilePairRequest {
                    pair_id: pairing.id,
                    secret,
                    device_name: Some("Phone".to_string()),
                },
                11,
                None,
            )
            .unwrap();
        (bridge, paired)
    }

    fn request(key_id: &str) -> MobileHelloRequest {
        MobileHelloRequest {
            key_id: key_id.to_string(),
            client_nonce: "ab".repeat(32),
        }
    }

    #[test]
    fn hmac_sha256_matches_rfc_4231_vectors() {
        // Test case 1.
        assert_eq!(
            lower_hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // Test case 2: a key shorter than the block.
        assert_eq!(
            lower_hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 3.
        assert_eq!(
            lower_hex(&hmac_sha256(&[0xaa; 20], &[0xdd; 50])),
            "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
        );
        // Test case 6: a key longer than the block is hashed first.
        assert_eq!(
            lower_hex(&hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn hello_wire_values_match_the_mobile_fixture() {
        // apps/mobile/__tests__/host-verification.test.ts asserts the same
        // values, so the two implementations cannot drift apart silently.
        let key = "mobile-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let key_id = hello_key_id(key);
        assert_eq!(
            key_id,
            "5dca0a11e97733af6f0993d068832e62dda7330cc810f53a840c3a99d2b0352a"
        );
        assert_eq!(
            hello_proof(
                key,
                "host-fixture",
                &key_id,
                &"11".repeat(32),
                &"22".repeat(32)
            ),
            "924a6589d89f1b2958f90ad67cb3ef5fe8820b615c847ea48b8a142e1c6f003b"
        );
    }

    #[test]
    fn hello_proves_possession_of_a_paired_device_key() {
        let (bridge, paired) = paired_bridge();
        let key_id = hello_key_id(&paired.device_key);
        let hello = bridge.hello("host-a", &request(&key_id)).unwrap();
        assert_eq!(hello.host_id, "host-a");
        assert_eq!(hello.server_nonce.len(), 64);
        assert!(is_lower_hex(&hello.server_nonce));
        assert_eq!(
            hello.proof,
            hello_proof(
                &paired.device_key,
                "host-a",
                &key_id,
                &"ab".repeat(32),
                &hello.server_nonce
            )
        );
        let again = bridge.hello("host-a", &request(&key_id)).unwrap();
        assert_ne!(again.server_nonce, hello.server_nonce);
        assert_ne!(again.proof, hello.proof);
    }

    #[test]
    fn hello_answers_unknown_revoked_and_disabled_devices_with_a_decoy() {
        let (bridge, paired) = paired_bridge();
        let key_id = hello_key_id(&paired.device_key);
        let valid = |hello: &MobileHelloResponse| {
            hello.proof
                == hello_proof(
                    &paired.device_key,
                    "host-a",
                    &key_id,
                    &"ab".repeat(32),
                    &hello.server_nonce,
                )
        };
        let well_formed = |hello: &MobileHelloResponse| {
            hello.host_id == "host-a"
                && hello.server_nonce.len() == 64
                && hello.proof.len() == 64
                && is_lower_hex(&hello.proof)
        };

        let unknown = bridge.hello("host-a", &request(&"0".repeat(64))).unwrap();
        assert!(well_formed(&unknown));

        bridge.set_enabled(false, 12);
        let disabled = bridge.hello("host-a", &request(&key_id)).unwrap();
        assert!(well_formed(&disabled));
        assert!(!valid(&disabled));

        bridge.set_enabled(true, 13);
        assert!(valid(&bridge.hello("host-a", &request(&key_id)).unwrap()));
        bridge.revoke_device(&paired.device_id, 14).unwrap();
        let revoked = bridge.hello("host-a", &request(&key_id)).unwrap();
        assert!(well_formed(&revoked));
        assert!(!valid(&revoked));
    }

    #[test]
    fn hello_rejects_malformed_identifiers_and_nonces() {
        let (bridge, paired) = paired_bridge();
        let key_id = hello_key_id(&paired.device_key);
        let long_key_id = "a".repeat(65);
        let upper_key_id = "A".repeat(64);
        for bad_key_id in ["", "abc", long_key_id.as_str(), upper_key_id.as_str()] {
            assert!(
                bridge.hello("host-a", &request(bad_key_id)).is_err(),
                "{bad_key_id:?}"
            );
        }
        let short_nonce = "a".repeat(31);
        let long_nonce = "a".repeat(129);
        let upper_nonce = "Z".repeat(64);
        let newline_nonce = format!("{}\n{}", "a".repeat(32), "b".repeat(32));
        for bad_nonce in [
            "",
            short_nonce.as_str(),
            long_nonce.as_str(),
            upper_nonce.as_str(),
            newline_nonce.as_str(),
        ] {
            let req = MobileHelloRequest {
                key_id: key_id.clone(),
                client_nonce: bad_nonce.to_string(),
            };
            assert!(bridge.hello("host-a", &req).is_err(), "{bad_nonce:?}");
        }
    }
}
