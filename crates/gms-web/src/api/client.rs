//! Typed `ApiClient` for `gms-server` endpoints.

use gms_api_dto::{
    AnalyzeMidiRequest, AnalyzeTracksResponse, AutoSweepRequest, AutoSweepResponse, BundleRequest,
    BundleResponse, CompactRequest, CompactTrackResultDto, GrooveRequest, GrooveResponse,
    ImportStageRequest, ImportStageResponse,
};

use super::error::ApiError;
use super::transport::{post_json, post_json_cancellable, CancelToken};
use super::url::validate_api_base_url;
use super::DEFAULT_API_BASE_URL;

/// Configurable API client pointing at `gms-server`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiClient {
    pub base_url: String,
}

impl Default for ApiClient {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_API_BASE_URL.to_string(),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl ApiClient {
    pub fn try_new(base_url: impl Into<String>) -> Result<Self, ApiError> {
        let validated = validate_api_base_url(&base_url.into())?;
        Ok(Self {
            base_url: validated,
        })
    }

    pub fn new(base_url: impl Into<String>) -> Self {
        Self::try_new(base_url).unwrap_or_default()
    }

    pub fn endpoint(&self, path: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        let suffix = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        format!("{base}{suffix}")
    }

    pub async fn analyze_midi(
        &self,
        req: &AnalyzeMidiRequest,
    ) -> Result<AnalyzeTracksResponse, ApiError> {
        post_json(&self.endpoint("/import/analyze"), req).await
    }

    #[allow(dead_code)]
    pub async fn stage_midi(
        &self,
        req: &ImportStageRequest,
    ) -> Result<ImportStageResponse, ApiError> {
        self.stage_midi_cancellable(req, None).await
    }

    pub async fn stage_midi_cancellable(
        &self,
        req: &ImportStageRequest,
        cancel: Option<&CancelToken>,
    ) -> Result<ImportStageResponse, ApiError> {
        post_json_cancellable(&self.endpoint("/import/stage"), req, cancel).await
    }

    pub async fn bundle(&self, req: &BundleRequest) -> Result<BundleResponse, ApiError> {
        post_json(&self.endpoint("/bundle"), req).await
    }

    pub async fn groove(&self, req: &GrooveRequest) -> Result<GrooveResponse, ApiError> {
        post_json(&self.endpoint("/groove"), req).await
    }

    pub async fn compact(&self, req: &CompactRequest) -> Result<CompactTrackResultDto, ApiError> {
        post_json(&self.endpoint("/compact"), req).await
    }

    pub async fn compact_auto_sweep(
        &self,
        req: &AutoSweepRequest,
    ) -> Result<AutoSweepResponse, ApiError> {
        post_json(&self.endpoint("/compact/auto-sweep"), req).await
    }
}
