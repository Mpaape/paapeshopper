//! Declarative source manifests: validation, compilation, transforms and
//! deterministic HTML/JSON extraction. No scripts, no eval, no free URLs.

pub mod execute;
pub mod manifest;
pub mod money;
pub mod platform;
pub mod transforms;
mod vtex;

pub use manifest::{
    compile_manifest, load_manifest_str, Binding, CompiledField, CompiledOperation, CompiledSource,
    FieldKind, FieldSource, Locator, ManifestError, Transport,
};
pub use transforms::{apply_pipeline, ExtractedValue, Transform};
