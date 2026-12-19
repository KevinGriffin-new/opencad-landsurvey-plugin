//! Land Survey — an external Open CAD Studio add-on, built as a `cdylib` the
//! host loads at runtime.
//!
//! It depends only on `ocs_plugin_api` (with the `host` feature) and `acadrust`
//! (the host's entity model) — never on the `OpenCADStudio` binary — so it
//! targets the stable contract: a [`PluginManifest`], a [`CadModule`] ribbon
//! tab ([`ribbon`]), a [`BuiltinPlugin`] entry point, and the `export_plugin!`
//! C-ABI export. Domain math lives in the host-free `landsurvey` engine crate
//! (`crates/landsurvey/`); [`dispatch`] is the glue that wraps it in commands,
//! entities, and XDATA.

use ocs_plugin_api::host::{BuiltinPlugin, HostApi, PluginTool};
use ocs_plugin_api::manifest::{ApiVersion, PluginManifest};
use ocs_plugin_api::ribbon::CadModule;

mod batch;
mod contour_dialog;
mod dispatch;
mod landxml_draw;
mod ribbon;
mod state;
mod tools;

/// Reverse-DNS plugin id; the key for per-tab state and the plugins folder.
pub const PLUGIN_ID: &str = "opencad.landsurvey";

// Keep these fields in sync with `plugin.toml` (version comes from Cargo.toml,
// which plugin.toml mirrors — bump both together).
static MANIFEST: PluginManifest = PluginManifest {
    id: PLUGIN_ID,
    name: "Land Survey",
    version: env!("CARGO_PKG_VERSION"),
    description: "Survey points, PNEZD, LandXML and data collector raw file (RW5, Sokkia SDR) import, field-to-finish linework and monument symbols, point labels, TIN surfaces, earthwork volumes, COGO, and coordinate transforms (RTS / Helmert / resection).",
    api_version: ApiVersion::CURRENT,
    ribbon_order: 50,
    // Every XDATA application this plugin writes (see dispatch.rs and
    // landxml_draw.rs). Declaring them lets the host pre-register the APPIDs
    // for DWG/DXF round-trip. Mirrored by plugin.toml's `xdata_apps`.
    xdata_apps: &[
        dispatch::XDATA_POINT,
        dispatch::XDATA_PLAN,
        dispatch::XDATA_SURFACE,
        dispatch::XDATA_PARCEL,
        dispatch::XDATA_FEATURE,
        dispatch::XDATA_FIGURE,
        dispatch::XDATA_SYMBOL,
        dispatch::XDATA_LABEL,
        landxml_draw::XDATA_ALIGN,
        landxml_draw::XDATA_PROFILE,
        landxml_draw::XDATA_XSECT,
    ],
    command_prefixes: &["LS_"],
};

/// The plugin entry point handed to the host.
struct LandSurveyPlugin;

impl BuiltinPlugin for LandSurveyPlugin {
    fn manifest(&self) -> &'static PluginManifest {
        &MANIFEST
    }

    fn ribbon(&self) -> Box<dyn CadModule> {
        Box::new(ribbon::LandSurveyModule)
    }

    fn dispatch(&self, host: &mut dyn HostApi, cmd: &str) -> bool {
        dispatch::handle(host, cmd)
    }

    /// AI tools for the host's automation bridge (MCP); see [`tools`].
    fn tools(&self) -> Vec<PluginTool> {
        tools::tools()
    }

    fn call_tool(&mut self, host: &mut dyn HostApi, name: &str, arguments: &str) -> Result<String, String> {
        tools::call(host, name, arguments)
    }
}

// Emit the C-ABI symbols the host loader looks for.
ocs_plugin_api::export_plugin!(LandSurveyPlugin);
