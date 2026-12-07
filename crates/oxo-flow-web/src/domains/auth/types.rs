use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LoginResponse {
    pub token: String,
    pub username: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct AuthMeResponse {
    pub authenticated: bool,
    pub username: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct UserResponse {
    pub id: String,
    pub username: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_user: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CreateUserRequest {
    pub username: String,
    pub role: Option<String>,
    pub password: Option<String>,
}

/// Body of `POST /api/auth/keys`: a human label for the new machine
/// credential (1–64 characters after trimming; default `unnamed`).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CreateApiKeyRequest {
    pub name: Option<String>,
}

/// Body of `POST /api/license/upload`: the license blob (bounded to
/// 64 KiB). The raw blob is never persisted — only its size and SHA-256
/// travel into audit metadata.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LicenseUploadRequest {
    pub license_data: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LicenseResponse {
    pub valid: bool,
    pub license_type: Option<String>,
    pub issued_to: Option<String>,
    pub commercial_use: String,
    pub contact: String,
    pub message: String,
}

// ---- OAuth2 types ----

/// Request to initiate an OAuth2 login flow.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OAuthAuthorizeRequest {
    /// Which provider to use: "orcid" or "github".
    pub provider: String,
    /// Redirect URI after authorization (must match registered callback).
    pub redirect_uri: Option<String>,
}

/// Response for OAuth2 authorization initiation (contains the provider's auth URL).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OAuthAuthorizeResponse {
    /// The authorization URL to redirect the user to.
    pub authorize_url: String,
    /// CSRF state token (stored in session).
    pub state: String,
}

/// Request to handle an OAuth2 callback after user authorization.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OAuthCallbackRequest {
    /// The authorization code from the provider.
    pub code: String,
    /// The CSRF state token from the authorization request.
    pub state: String,
    /// Which provider: "orcid" or "github".
    pub provider: Option<String>,
    /// The redirect URI used for the authorization request. When omitted,
    /// the server resolves it exactly like `/oauth/authorize` does
    /// (`OXO_FLOW_OAUTH_REDIRECT_URI`, then the documented fallback). When
    /// present it must equal the URI the state was issued for (issue #1141).
    pub redirect_uri: Option<String>,
}

/// Response after successful OAuth2 callback.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OAuthCallbackResponse {
    /// Session token for subsequent API calls.
    pub token: String,
    /// Provider-specific user ID (e.g., ORCID iD).
    pub provider_user_id: String,
    /// Display name from the provider.
    pub username: String,
    /// Assigned role.
    pub role: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_login_request_roundtrip() {
        let req = LoginRequest {
            username: "admin".into(),
            password: "secret".into(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: LoginRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.username, req.username);
    }

    #[test]
    fn test_login_response_roundtrip() {
        let resp = LoginResponse {
            token: "abc123".into(),
            username: "admin".into(),
            role: "admin".into(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: LoginResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.token, resp.token);
    }

    #[test]
    fn test_auth_me_response_roundtrip() {
        let resp = AuthMeResponse {
            authenticated: true,
            username: Some("admin".into()),
            role: Some("admin".into()),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: AuthMeResponse = serde_json::from_str(&json).unwrap();
        assert!(back.authenticated);
    }

    #[test]
    fn test_user_response_roundtrip() {
        let resp = UserResponse {
            id: "u1".into(),
            username: "admin".into(),
            role: "admin".into(),
            auth_type: Some("password".into()),
            os_user: None,
            created_at: "2024-01-01".into(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: UserResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.id, resp.id);
    }

    #[test]
    fn test_create_user_request_roundtrip() {
        let req = CreateUserRequest {
            username: "newuser".into(),
            role: Some("viewer".into()),
            password: Some("pass".into()),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: CreateUserRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.username, req.username);
    }

    #[test]
    fn test_license_response_roundtrip() {
        let resp = LicenseResponse {
            valid: true,
            license_type: Some("MIT".into()),
            issued_to: Some("user".into()),
            commercial_use: "yes".into(),
            contact: "w_shixiang@163.com".into(),
            message: "license valid".into(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: LicenseResponse = serde_json::from_str(&json).unwrap();
        assert!(back.valid);
    }
}
