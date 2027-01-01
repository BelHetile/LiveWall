use crate::error::{Error, Result};
use crate::saved::SavedLogin;
use prost::Message;
use std::time::{Duration, Instant};
use steamroom::auth::{AuthClientId, AuthTokens, PollInterval};
use steamroom::client::{Encrypted, LoggedIn, Ready, SteamClient};
use steamroom::connection::{CmServer, Protocol};
use steamroom::generated::{
    CAuthenticationBeginAuthSessionViaQrRequest, CAuthenticationPollAuthSessionStatusRequest,
    CAuthenticationPollAuthSessionStatusResponse,
};
use steamroom::transport::tcp::TcpTransport;
use steamroom::transport::websocket::WebSocketTransport;
use steamroom_client::login::{
    ConfirmationChallenge, CredentialsLoginFlow, GuardType as ClientGuardType, LoginBuilder,
    LoginError, PreparedLoginBuilder,
};

pub const DEFAULT_DEVICE_NAME: &str = "LiveWall";
pub const QR_TIMEOUT: Duration = Duration::from_mins(15);

#[derive(Clone)]
pub struct SteamSession {
    client: SteamClient<LoggedIn>,
    account_name: String,
    refresh_token: String,
}

impl SteamSession {
    pub fn account_name(&self) -> &str {
        return &self.account_name;
    }

    pub fn steam_id(&self) -> Result<u64> {
        return crate::account::steam_id(&self.refresh_token);
    }

    pub fn client(&self) -> &SteamClient<LoggedIn> {
        return &self.client;
    }

    pub fn login(&self) -> SavedLogin {
        return SavedLogin {
            account_name: self.account_name.clone(),
            refresh_token: self.refresh_token.clone(),
        };
    }
}

fn ensure_crypto() {
    steamroom::tls::ensure_crypto_provider();
}

async fn connect_ready() -> Result<SteamClient<Ready>> {
    ensure_crypto();
    let servers = match tokio::time::timeout(Duration::from_secs(15), CmServer::fetch()).await {
        Ok(Ok(servers)) => servers,
        _ => CmServer::defaults(),
    };
    let mut ordered: Vec<&CmServer> = servers
        .iter()
        .filter(|server| server.protocol == Protocol::Tcp)
        .collect();
    ordered.extend(
        servers
            .iter()
            .filter(|server| server.protocol == Protocol::WebSocket),
    );
    let mut last_error = None;
    for server in ordered {
        match tokio::time::timeout(Duration::from_secs(15), Box::pin(connect_server(server))).await
        {
            Ok(Ok(client)) => return Ok(client),
            Ok(Err(error)) => last_error = Some(error),
            Err(_) => last_error = Some(Error::Timeout("connecting to Steam")),
        }
    }
    return Err(last_error.unwrap_or(Error::Login(LoginError::NoCmServers)));
}

async fn connect_server(server: &CmServer) -> Result<SteamClient<Ready>> {
    let encrypted: SteamClient<Encrypted> = match server.protocol {
        Protocol::Tcp => {
            let transport = TcpTransport::connect(server).await?;
            let (client, _rx) = SteamClient::connect(transport).await?;
            client.encrypt().await?
        }
        Protocol::WebSocket => {
            let transport = Box::pin(WebSocketTransport::connect(server)).await?;
            let (client, _rx) = SteamClient::connect_ws(transport).await?;
            client
        }
    };
    return Ok(encrypted.prepare().await?);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrEvent {
    NewUrl(String),
    Scanned,
}

pub struct QrSession {
    client: Option<SteamClient<Ready>>,
    client_id: AuthClientId,
    request_id: Vec<u8>,
    challenge_url: String,
    interval: Duration,
    device_name: String,
}

impl QrSession {
    pub async fn begin(device_name: &str) -> Result<Self> {
        let client = connect_ready().await?;
        let request = CAuthenticationBeginAuthSessionViaQrRequest {
            device_friendly_name: Some(device_name.to_string()),
            platform_type: Some(1),
            ..Default::default()
        };
        let session = client.begin_auth_session_via_qr(request).await?;
        let client_id = session
            .client_id
            .ok_or(Error::Login(LoginError::MissingField("client_id")))?;
        let request_id = session
            .request_id
            .ok_or(Error::Login(LoginError::MissingField("request_id")))?;
        let challenge_url = session
            .challenge_url
            .ok_or(Error::Login(LoginError::MissingField("challenge_url")))?;
        let interval = session
            .poll_interval
            .unwrap_or(PollInterval::DEFAULT)
            .as_duration();
        return Ok(Self {
            client: Some(client),
            client_id,
            request_id,
            challenge_url,
            interval,
            device_name: device_name.to_string(),
        });
    }

    pub fn challenge_url(&self) -> &str {
        return &self.challenge_url;
    }

    pub async fn wait(mut self, mut on_event: impl FnMut(QrEvent)) -> Result<SteamSession> {
        let deadline = Instant::now() + QR_TIMEOUT;
        let mut scanned = false;
        loop {
            if Instant::now() >= deadline {
                return Err(Error::Timeout("Steam QR sign-in"));
            }
            tokio::time::sleep(self.interval).await;
            let reply = self.poll().await?;
            let outcome = qr_step(
                &mut self.client_id,
                &mut self.challenge_url,
                &mut scanned,
                &reply,
            )?;
            for event in outcome.events {
                on_event(event);
            }
            if let Some((account, refresh)) = outcome.approved {
                let client = self
                    .client
                    .take()
                    .ok_or_else(|| Error::Parse("steam client already used".to_string()))?;
                let logged_in = Box::pin(
                    PreparedLoginBuilder::new(client)
                        .device_name(&self.device_name)
                        .with_refresh_token(account.clone(), refresh.clone())
                        .login(),
                )
                .await?;
                return Ok(SteamSession {
                    client: logged_in,
                    account_name: account,
                    refresh_token: refresh,
                });
            }
        }
    }

    async fn poll(&self) -> Result<CAuthenticationPollAuthSessionStatusResponse> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| Error::Parse("steam client missing".to_string()))?;
        let request = CAuthenticationPollAuthSessionStatusRequest {
            client_id: Some(self.client_id.raw()),
            request_id: Some(self.request_id.clone()),
            ..Default::default()
        };
        let response = client
            .call_service_method_non_authed(
                "Authentication.PollAuthSessionStatus#1",
                &request.encode_to_vec(),
            )
            .await?;
        return Ok(response.decode()?);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrOutcome {
    pub events: Vec<QrEvent>,
    pub approved: Option<(String, String)>,
}

pub fn qr_step(
    client_id: &mut AuthClientId,
    url: &mut String,
    scanned: &mut bool,
    reply: &CAuthenticationPollAuthSessionStatusResponse,
) -> Result<QrOutcome> {
    let mut events = Vec::new();
    if let Some(id) = reply.new_client_id {
        *client_id = AuthClientId::new(id);
    }
    if let Some(new_url) = reply.new_challenge_url.as_ref()
        && !new_url.is_empty()
        && new_url != url
    {
        url.clone_from(new_url);
        events.push(QrEvent::NewUrl(new_url.clone()));
    }
    if reply.had_remote_interaction == Some(true) && !*scanned {
        *scanned = true;
        events.push(QrEvent::Scanned);
    }
    let approved = match (reply.access_token.as_ref(), reply.refresh_token.as_ref()) {
        (Some(access), Some(refresh)) if !access.is_empty() && !refresh.is_empty() => {
            let account = reply
                .account_name
                .clone()
                .filter(|name| !name.is_empty())
                .ok_or(Error::Login(LoginError::MissingField("account_name")))?;
            Some((account, refresh.clone()))
        }
        _ => None,
    };
    return Ok(QrOutcome { events, approved });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    EmailCode,
    DeviceCode,
    DeviceConfirmation,
    EmailConfirmation,
}

impl Guard {
    fn from_client(kind: ClientGuardType) -> Option<Self> {
        return match kind {
            ClientGuardType::EmailCode => Some(Self::EmailCode),
            ClientGuardType::DeviceCode => Some(Self::DeviceCode),
            ClientGuardType::DeviceConfirmation => Some(Self::DeviceConfirmation),
            ClientGuardType::EmailConfirmation => Some(Self::EmailConfirmation),
            _ => None,
        };
    }
}

pub struct GuardPrompt {
    challenge: ConfirmationChallenge,
    code_kinds: Vec<Guard>,
    confirmation_kinds: Vec<Guard>,
}

impl GuardPrompt {
    pub fn code_kinds(&self) -> &[Guard] {
        return &self.code_kinds;
    }

    pub fn confirmation_kinds(&self) -> &[Guard] {
        return &self.confirmation_kinds;
    }

    pub fn accepts_code(&self) -> bool {
        return !self.code_kinds.is_empty();
    }

    pub fn accepts_confirmation(&self) -> bool {
        return !self.confirmation_kinds.is_empty();
    }

    pub fn preferred_code(&self) -> Option<Guard> {
        return self
            .code_kinds
            .iter()
            .find(|kind| **kind == Guard::DeviceCode)
            .or_else(|| self.code_kinds.first())
            .copied();
    }

    pub async fn submit_code(&self, code: &str, kind: Guard) -> Result<()> {
        let kind = match kind {
            Guard::EmailCode => ClientGuardType::EmailCode,
            Guard::DeviceCode => ClientGuardType::DeviceCode,
            Guard::DeviceConfirmation => ClientGuardType::DeviceConfirmation,
            Guard::EmailConfirmation => ClientGuardType::EmailConfirmation,
        };
        let code = code.trim();
        if code.is_empty() {
            return Err(Error::InvalidInput("empty Steam Guard code".to_string()));
        }
        self.challenge.submit_code(code, kind).await?;
        return Ok(());
    }

    pub async fn wait_tokens(&self) -> Result<AuthTokens> {
        return Ok(self.challenge.wait_for_tokens().await?);
    }

    pub async fn finish(self, tokens: AuthTokens) -> Result<SteamSession> {
        let account = tokens
            .account_name
            .clone()
            .filter(|name| !name.is_empty())
            .ok_or(Error::Login(LoginError::MissingField("account_name")))?;
        let refresh = tokens.refresh_token.clone();
        let approved = self.challenge.into_approved(tokens);
        let client = approved.finish().await?;
        return Ok(SteamSession {
            client,
            account_name: account,
            refresh_token: refresh,
        });
    }
}

pub enum PasswordLogin {
    Done(SteamSession),
    Guard(GuardPrompt),
}

pub async fn password_login(
    account: &str,
    password: &str,
    device_name: &str,
) -> Result<PasswordLogin> {
    if account.trim().is_empty() {
        return Err(Error::InvalidInput("account name is empty".to_string()));
    }
    let client = connect_ready().await?;
    let flow = Box::pin(
        PreparedLoginBuilder::new(client)
            .device_name(device_name)
            .with_credentials(account, password)
            .begin(),
    )
    .await?;
    return match flow {
        CredentialsLoginFlow::Approved(approved) => {
            let tokens = approved.tokens();
            let account_name = tokens
                .account_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| account.to_string());
            let refresh = tokens.refresh_token.clone();
            let client = approved.finish().await?;
            return Ok(PasswordLogin::Done(SteamSession {
                client,
                account_name,
                refresh_token: refresh,
            }));
        }
        CredentialsLoginFlow::NeedsConfirmation(challenge) => {
            let code_kinds = challenge
                .code_kinds()
                .iter()
                .filter_map(|kind| Guard::from_client(*kind))
                .collect();
            let confirmation_kinds = challenge
                .confirmation_kinds()
                .iter()
                .filter_map(|kind| Guard::from_client(*kind))
                .collect();
            Ok(PasswordLogin::Guard(GuardPrompt {
                challenge,
                code_kinds,
                confirmation_kinds,
            }))
        }
        _ => Err(Error::Login(LoginError::NoSupportedConfirmation)),
    };
}

pub async fn resume(saved: &SavedLogin, device_name: &str) -> Result<SteamSession> {
    if saved.account_name.trim().is_empty() || saved.refresh_token.is_empty() {
        return Err(Error::InvalidInput(
            "saved Steam login is incomplete".to_string(),
        ));
    }
    let client = Box::pin(
        LoginBuilder::new()
            .device_name(device_name)
            .with_refresh_token(saved.account_name.clone(), saved.refresh_token.clone())
            .login(),
    )
    .await
    .map_err(|error| match error {
        LoginError::Transport(steamroom::Error::Connection(
            steamroom::error::ConnectionError::LogonFailed(result),
        )) => Error::Login(LoginError::LogonFailed(result)),
        other => Error::Login(other),
    })?;
    return Ok(SteamSession {
        client,
        account_name: saved.account_name.clone(),
        refresh_token: saved.refresh_token.clone(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_reply_follows_new_client_id_and_new_url() {
        let mut client_id = AuthClientId::new(10);
        let mut url = "https://s.team/q/1".to_string();
        let mut scanned = false;
        let follow = CAuthenticationPollAuthSessionStatusResponse {
            new_client_id: Some(20),
            new_challenge_url: Some("https://s.team/q/2".to_string()),
            ..Default::default()
        };
        let outcome = qr_step(&mut client_id, &mut url, &mut scanned, &follow).expect("step");
        assert_eq!(client_id.raw(), 20);
        assert_eq!(url, "https://s.team/q/2");
        assert_eq!(
            outcome.events,
            vec![QrEvent::NewUrl("https://s.team/q/2".to_string())]
        );
        assert!(outcome.approved.is_none());

        let same = CAuthenticationPollAuthSessionStatusResponse {
            new_client_id: None,
            new_challenge_url: Some("https://s.team/q/2".to_string()),
            ..Default::default()
        };
        let outcome = qr_step(&mut client_id, &mut url, &mut scanned, &same).expect("step");
        assert!(outcome.events.is_empty());
        assert_eq!(client_id.raw(), 20);
    }

    #[test]
    fn qr_reply_reports_scan_once_and_then_tokens() {
        let mut client_id = AuthClientId::new(1);
        let mut url = "https://s.team/q/1".to_string();
        let mut scanned = false;
        let wait = CAuthenticationPollAuthSessionStatusResponse {
            had_remote_interaction: Some(true),
            ..Default::default()
        };
        let first = qr_step(&mut client_id, &mut url, &mut scanned, &wait).expect("step");
        assert_eq!(first.events, vec![QrEvent::Scanned]);
        assert!(first.approved.is_none());
        let second = qr_step(&mut client_id, &mut url, &mut scanned, &wait).expect("step");
        assert!(second.events.is_empty());

        let partial = CAuthenticationPollAuthSessionStatusResponse {
            access_token: Some("access".to_string()),
            refresh_token: None,
            account_name: Some("someone".to_string()),
            ..Default::default()
        };
        assert!(
            qr_step(&mut client_id, &mut url, &mut scanned, &partial)
                .expect("step")
                .approved
                .is_none()
        );
        let tokens = CAuthenticationPollAuthSessionStatusResponse {
            access_token: Some("access".to_string()),
            refresh_token: Some("refresh".to_string()),
            account_name: Some("someone".to_string()),
            ..Default::default()
        };
        let done = qr_step(&mut client_id, &mut url, &mut scanned, &tokens).expect("step");
        assert_eq!(
            done.approved,
            Some(("someone".to_string(), "refresh".to_string()))
        );
    }

    #[test]
    fn qr_tokens_without_account_name_fail() {
        let mut client_id = AuthClientId::new(1);
        let mut url = "https://s.team/q/1".to_string();
        let mut scanned = false;
        let tokens = CAuthenticationPollAuthSessionStatusResponse {
            access_token: Some("access".to_string()),
            refresh_token: Some("refresh".to_string()),
            account_name: None,
            ..Default::default()
        };
        assert!(matches!(
            qr_step(&mut client_id, &mut url, &mut scanned, &tokens),
            Err(Error::Login(LoginError::MissingField("account_name")))
        ));
    }
}
