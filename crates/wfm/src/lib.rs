//! Unified Windows Font Manager service library (`ADR-0005`).

pub mod activation;
pub mod service;
pub mod specimen;

pub use service::{
    DEFAULT_LIMIT, FontService, MAX_LIMIT, PageParams, ServiceError, pipe_name_for_root,
};
pub use specimen::{RenderSpecimenRequest, RenderSpecimenResult};
