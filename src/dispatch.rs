//! Command routing for the Land Survey add-on. All `LS_` commands land here via
//! `BuiltinPlugin::dispatch`. Geometry/COGO math lives in the host-free
//! `landsurvey` engine crate; this file is the glue that turns engine output
//! into `acadrust` entities + XDATA on the active document.

use std::fs;

use codec::xdata::{ExtendedDataRecord, XDataValue};
use codec::entities::{Insert, Mesh, Polyline3D, Solid};
use codec::{
    Arc as CadArc, Circle, Color, EntityType, Line, LwPolyline, Point as CadPoint, Text, Vector2, Vector3,
};

use ocs_plugin_api::host::{HostApi, LayerConfig, TableOperation};


use landsurvey::label_style::{self, LabelStyles};
use landsurvey::surface::{self, Surface};

use crate::batch::Batch;
use crate::landxml_draw;
use landsurvey::{cogo, landxml, plan, pnezd, resection, rw5, transform, viz};

/// XDATA application carrying survey metadata on a `Point` entity.
/// Record values: `[String(point_number), String(description)]`.
pub const XDATA_POINT: &str = "LANDSURVEY_POINT";

/// XDATA application tagging a point label, so selecting the label shows the
/// point it belongs to. Record values: `[String(point_number),
/// String(description), String(elevation), String(field)]`, `field` being
/// `number`, `elevation` or `description`. `LS_POINTLABEL` replaces every
/// entity carrying it when it redraws labels.
pub const XDATA_LABEL: &str = "LANDSURVEY_LABEL";

/// Point label layers, one per field, so each can be turned off.
const LABEL_LAYER_NUMBER: &str = "LS-PTNUM";
const LABEL_LAYER_ELEVATION: &str = "LS-PTELEV";
const LABEL_LAYER_DESCRIPTION: &str = "LS-PTDESC";

/// XDATA application tagging entities imported from a recognized plan.
/// Record values: `[String(source_filename)]`.
pub const XDATA_PLAN: &str = "LANDSURVEY_PLAN";

/// XDATA application tagging entities drawn for a surface / earthwork result.
/// Record values: `[String(surface_name), String(kind)]` where `kind` is one of
/// `TIN`, `CUTFILL`, `LABEL`.
pub const XDATA_SURFACE: &str = "LANDSURVEY_SURFACE";

/// XDATA application tagging a parcel boundary (LandXML `<Parcel>`).
/// Record values: `[String(name), String(description)]`.
pub const XDATA_PARCEL: &str = "LANDSURVEY_PARCEL";

/// XDATA application tagging a plan feature (LandXML `<PlanFeature>`).
/// Record values: `[String(name), String(description)]`.
pub const XDATA_FEATURE: &str = "LANDSURVEY_FEATURE";

/// XDATA application tagging a field-to-finish figure drawn by `LS_FINISH`.
/// Record values: `[String(string), String(code), String(first_point),
/// String(last_point), String(point_count)]`. `LS_FINISH` replaces every
/// entity carrying it when re-run.
pub const XDATA_FIGURE: &str = "LANDSURVEY_FIGURE";

/// XDATA application tagging a symbol placed by `LS_FINISH` (a block insert,
/// or each piece of plain geometry when the host cannot define blocks).
/// Record values: `[String(point), String(code), String(symbol)]`.
/// `LS_FINISH` replaces every entity carrying it when re-run.
pub const XDATA_SYMBOL: &str = "LANDSURVEY_SYMBOL";

/// Default plot scale `1:n` for symbols when neither `scale=` nor
/// `LS_LABELSTYLE SCALE` gives one.
const DEFAULT_PLOT_SCALE: f64 = 500.0;

/// Default world-unit height for imported plan labels (the source JSON carries
/// no text height).
const PLAN_TEXT_HEIGHT: f64 = 2.0;

pub fn handle(host: &mut dyn HostApi, cmd: &str) -> bool {
    // Route on the first whitespace-delimited token; keep the original `cmd`
    // for argument parsing (paths/coords are case- and content-sensitive).
    let verb = cmd.split_whitespace().next().unwrap_or("").to_uppercase();
    if !(verb.starts_with("LS_") || verb == "LANDXMLIMPORT") {
        return false;
    }
    // XDATA records round-trip natively since acadrust e88a9a6 / OCS #249
    // (records encode to EED on save and decode back on read), so commands
    // read and write tags through the host API with no extra codec pass.
    // The host registers a novel layer (default properties) when an entity
    // first uses it (OCS #252). Creating layers with properties is possible
    // through `HostApi::add_layer` / `table_operation` (API v7) but not used
    // yet; see "Host scripting" in docs/field-to-finish-design.md.
    dispatch_verb(host, &verb, cmd)
}

fn dispatch_verb(host: &mut dyn HostApi, verb: &str, cmd: &str) -> bool {
    match verb {
        "LS_HELLO" => {
            host.push_info(
                "Land Survey plugin ready. Points: LS_PNEZD, LS_PNEZDOUT, LS_POINT, LS_RAW, LS_LIST, \
                 LS_AUTOLABEL, LS_POINTLABEL. \
                 Field-to-finish: LS_FINISH (lines, symbols), LS_LIBRARY. \
                 Import / export: LS_IMPORTPLAN, LS_LANDXML, LS_LANDXMLOUT. \
                 Surfaces: LS_SURFACE, LS_VOLUME, LS_DATUM, LS_CONTOURS. \
                 COGO / transforms: LS_INVERSE, LS_RTS, LS_HELMERT, LS_RESECT. \
                 Labels: LS_LABELSTYLE. \
                 See PLUGIN.md for usage.",
            );
            true
        }
        "LS_PNEZD" => {
            import_pnezd(host, cmd);
            true
        }
        "LS_RAW" | "LS_RW5" => {
            import_raw(host, cmd);
            true
        }
        "LS_AUTOLABEL" => {
            auto_label_toggle(host, cmd);
            true
        }
        "LS_POINTLABEL" => {
            point_label_cmd(host, cmd);
            true
        }
        "LS_IMPORTPLAN" => {
            import_plan(host, cmd);
            true
        }
        "LS_INVERSE" => {
            inverse(host, cmd);
            true
        }
        "LS_LABELSTYLE" => {
            label_style_cmd(host, cmd);
            true
        }
        "LS_VOLUME" => {
            volume(host, cmd);
            true
        }
        "LS_SURFACE" => {
            build_surface(host, cmd);
            true
        }
        // `LS_LANDXML` is our own ribbon command; `LANDXMLIMPORT` is the host's
        // Insert-tab button verb — we handle it so the host can dispatch LandXML
        // import to this plugin (per OpenCADStudio issue #157).
        "LS_LANDXML" | "LANDXMLIMPORT" => {
            import_landxml(host, cmd);
            true
        }
        "LS_LANDXMLOUT" => {
            export_landxml(host, cmd);
            true
        }
        "LS_CONTOURS" => {
            draw_contours(host, cmd);
            true
        }
        crate::contour_dialog::INTERNAL_COMMAND => {
            apply_contour_dialog(host, cmd);
            true
        }
        "LS_DATUM" => {
            datum_volume(host, cmd);
            true
        }
        "LS_RTS" => {
            rts(host, cmd);
            true
        }
        "LS_HELMERT" => {
            helmert(host, cmd);
            true
        }
        "LS_RESECT" => {
            resect(host, cmd);
            true
        }
        "LS_LIST" => {
            list_points(host);
            true
        }
        "LS_PNEZDOUT" => {
            export_pnezd(host, cmd);
            true
        }
        "LS_POINT" => {
            create_point(host, cmd);
            true
        }
        "LS_FINISH" => {
            finish(host, cmd);
            true
        }
        "LS_LIBRARY" => {
            library_cmd(host, cmd);
            true
        }
        _ => false,
    }
}

/// First whitespace-delimited argument after the command verb, trimmed.
fn first_arg(cmd: &str) -> &str {
    cmd.splitn(2, char::is_whitespace)
        .nth(1)
        .map(str::trim)
        .unwrap_or("")
}

/// Arguments of `LS_PNEZD`: the path plus its optional keywords.
#[derive(Debug, PartialEq)]
struct PnezdArgs<'a> {
    path: &'a str,
    fmt: pnezd::Format,
    preview: bool,
    detail: bool,
}

/// Split `LS_PNEZD`'s arguments into the path and its keywords (`pnezd`,
/// `penzd`, `preview`, `detail`, any case, any order). Keywords may come after
/// the path, as typed on the command line, or before it, as the ribbon's file
/// picker sends them (`LS_PNEZD PENZD <path>`, #89). The path may contain spaces.
fn pnezd_args(rest: &str) -> PnezdArgs<'_> {
    let mut args = PnezdArgs {
        path: rest.trim(),
        fmt: pnezd::Format::pnezd(),
        preview: false,
        detail: false,
    };
    let apply = |word: &str, args: &mut PnezdArgs| -> bool {
        match word.to_ascii_lowercase().as_str() {
            "penzd" => args.fmt = pnezd::Format::penzd(),
            "pnezd" => args.fmt = pnezd::Format::pnezd(),
            "preview" => args.preview = true,
            "detail" => args.detail = true,
            _ => return false,
        }
        true
    };
    // Leading keywords: only when something follows them, so a lone word is
    // still read as the path.
    while let Some(idx) = args.path.find(char::is_whitespace) {
        if !apply(&args.path[..idx], &mut args) {
            break;
        }
        args.path = args.path[idx..].trim_start();
    }
    // Trailing keywords.
    while let Some(idx) = args.path.rfind(char::is_whitespace) {
        if !apply(&args.path[idx + 1..], &mut args) {
            break;
        }
        args.path = args.path[..idx].trim_end();
    }
    args
}

/// `LS_PNEZD [pnezd|penzd] <path> [pnezd|penzd] [detail] [preview]` — import a
/// point file as labeled `Point` entities, grouped onto a per-feature-code layer (`LS-PT-<CODE>`) and
/// tagged with `LANDSURVEY_POINT` XDATA (number + description). `preview` parses
/// and reports without drawing. Delimiter (comma/tab/space) is auto-detected.
fn import_pnezd(host: &mut dyn HostApi, cmd: &str) {
    let rest = first_arg(cmd);
    if rest.is_empty() {
        host.push_info(
            "Usage: LS_PNEZD <path-to-points> [pnezd|penzd] [detail] [preview]  \
             (labels show the point number; add 'detail' for elevation + \
             description; delimiter auto-detected)",
        );
        return;
    }

    let PnezdArgs { path, fmt, preview, detail } = pnezd_args(rest);

    let text = match read_text(path) {
        Ok(t) => t,
        Err(e) => {
            host.push_error(&format!("LS_PNEZD: cannot read \"{path}\": {e}"));
            return;
        }
    };

    let outcome = pnezd::parse_with(&text, &fmt);
    if outcome.points.is_empty() {
        host.push_error(&format!(
            "LS_PNEZD: no valid points in \"{path}\" ({} line(s) skipped).",
            outcome.skipped
        ));
        return;
    }

    // Preview: report what WOULD import — no changes to the drawing.
    if preview {
        let order = if fmt.easting < fmt.northing { "PENZD" } else { "PNEZD" };
        host.push_output(&format!(
            "LS_PNEZD preview \"{path}\" — order {order}: {} point(s), {} skipped. First rows:",
            outcome.points.len(),
            outcome.skipped
        ));
        for p in outcome.points.iter().take(5) {
            host.push_output(&format!(
                "  {:<8} E {:.3}  N {:.3}  Z {:.3}  {}",
                p.number, p.easting, p.northing, p.elevation, p.description
            ));
        }
        if outcome.points.len() > 5 {
            host.push_output(&format!("  … and {} more", outcome.points.len() - 5));
        }
        return;
    }

    host.push_undo("LS_PNEZD import");
    let (added, total) = draw_survey_points(host, &outcome.points, detail);

    host.bump_geometry();
    host.set_dirty();
    let skipped = if outcome.skipped > 0 {
        format!(", {} line(s) skipped", outcome.skipped)
    } else {
        String::new()
    };
    host.push_output(&format!(
        "LS_PNEZD: imported {added} labeled point(s){skipped}, grouped by code. \
         {total} this session."
    ));
}

/// Draw survey points as `Point` entities on per-code layers (`LS-PT-<CODE>`),
/// tagged with `LANDSURVEY_POINT` XDATA (number + description) and labelled
/// unless `LS_AUTOLABEL OFF`. Returns `(added, total imported this session)`.
fn draw_survey_points(
    host: &mut dyn HostApi,
    points: &[pnezd::PnezdPoint],
    detail: bool,
) -> (usize, usize) {
    // Label/marker sizing follows MicroSurvey MSannotate proportions: a SMALL
    // precise marker with the point number hugging it (~half a text-height
    // away). The number — not the marker — is the prominent element. Text
    // height scales to the survey extent so it stays legible at zoom-extents.
    draw_survey_points_sized(host, points, detail, label_height(points))
}

/// [`draw_survey_points`] with the label text height `h` given.
fn draw_survey_points_sized(
    host: &mut dyn HostApi,
    points: &[pnezd::PnezdPoint],
    detail: bool,
    h: f64,
) -> (usize, usize) {
    let marker = {
        let header = &mut host.document_mut().header;
        if header.point_display_mode == 0 {
            header.point_display_mode = 3; // '×' glyph
        }
        if header.point_display_size == 0.0 {
            // A modest tick (~0.4×H), not a giant ×; the label carries the eye.
            header.point_display_size = h * 0.4;
        }
        header.point_display_size
    };
    // Hug the marker: clear its arm (~half the display size) plus a small gap,
    // matching MSannotate's ~0.47×H point-number offset for a small marker.
    let off = marker * 0.5 + h * 0.3;
    let (auto_label, fields) = {
        let st = crate::state::state();
        (!st.suppress_labels, if detail { crate::state::LabelFields::ALL } else { st.label_fields })
    };

    // One bulk add: per-point round trips made large files quadratic (#38).
    let mut batch = Batch::new();
    let mut starts = Vec::with_capacity(points.len());
    for p in points {
        let layer = code_layer(p.code());
        // World mapping: X = Easting, Y = Northing, Z = Elevation.
        let pt = EntityType::Point(CadPoint::at(Vector3::new(p.easting, p.northing, p.elevation)));
        let mut rec = ExtendedDataRecord::new(XDATA_POINT);
        rec.add_value(XDataValue::String(p.number.clone()));
        rec.add_value(XDataValue::String(p.description.clone()));
        starts.push(batch.len());
        batch.add_tagged(pt, &layer, rec);

        if auto_label {
            for (text, layer, rec) in point_labels(p, h, off, fields) {
                batch.add_tagged(text, layer, rec);
            }
        }
    }
    let accepted = batch.commit(host);
    let added = starts.iter().filter(|&&i| i < accepted).count();

    let mut st = crate::state::state();
    st.imported += added;
    (added, st.imported)
}

/// `LS_AUTOLABEL [ON|OFF]` — toggle whether `LS_PNEZD` draws point-number
/// labels on import. With no argument, reports the current state.
fn auto_label_toggle(host: &mut dyn HostApi, cmd: &str) {
    let arg = first_arg(cmd).trim().to_ascii_uppercase();
    if !matches!(arg.as_str(), "" | "ON" | "OFF") {
        host.push_info("Usage: LS_AUTOLABEL [ON|OFF]");
        return;
    }
    let on = {
        let mut st = crate::state::state();
        match arg.as_str() {
            "OFF" => st.suppress_labels = true,
            "ON" => st.suppress_labels = false,
            _ => {}
        }
        !st.suppress_labels
    };
    host.push_output(&format!(
        "LS_AUTOLABEL: point labels {} on import.",
        if on { "ON" } else { "OFF" }
    ));
}

/// Per-feature-code layer name: `LS-PT-<CODE>` (code upper-cased, DWG-illegal
/// characters replaced with `_`), or `LS-POINTS` when the point has no code.
fn code_layer(code: &str) -> String {
    if code.is_empty() {
        return "LS-POINTS".to_string();
    }
    format!("LS-PT-{}", layer_safe(code))
}

/// `code` upper-cased with DWG-illegal layer-name characters replaced by `_`.
fn layer_safe(code: &str) -> String {
    code.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Read a text input file in whatever encoding it was exported in (UTF-8,
/// UTF-16 with a BOM, or Windows-1252); see [`landsurvey::text::decode`].
fn read_text(path: impl AsRef<std::path::Path>) -> std::io::Result<String> {
    fs::read(path).map(|bytes| landsurvey::text::decode(&bytes))
}

/// Point-number text height scaled to the point set's 2-D extent, so labels
/// stay legible at zoom-extents whether the survey spans metres or kilometres
/// (MicroSurvey sizes labels to the drawing rather than to a fixed value).
fn label_height(points: &[pnezd::PnezdPoint]) -> f64 {
    let (mut minx, mut maxx, mut miny, mut maxy) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in points {
        minx = minx.min(p.easting);
        maxx = maxx.max(p.easting);
        miny = miny.min(p.northing);
        maxy = maxy.max(p.northing);
    }
    ((maxx - minx).max(maxy - miny) / 40.0).max(1.0)
}

/// A point's labels, up-right of the mark: the number at text height `h`,
/// then the elevation and the description on the lines below it at 0.75 `h`,
/// each on its own layer and tagged `LANDSURVEY_LABEL` with the point's data.
/// A zero elevation (a file without elevations) and an empty description are
/// not labelled.
fn point_labels(
    p: &pnezd::PnezdPoint,
    h: f64,
    off: f64,
    fields: crate::state::LabelFields,
) -> Vec<(EntityType, &'static str, ExtendedDataRecord)> {
    let x = p.easting + off;
    let mut y = p.northing + off;
    let elevation = format!("{:.2}", p.elevation);
    let mut lines: Vec<(String, f64, &'static str, &'static str)> = Vec::new();
    if fields.number {
        lines.push((p.number.clone(), h, LABEL_LAYER_NUMBER, "number"));
    }
    if fields.elevation && p.elevation != 0.0 {
        lines.push((elevation.clone(), h * 0.75, LABEL_LAYER_ELEVATION, "elevation"));
    }
    if fields.description && !p.description.trim().is_empty() {
        lines.push((p.description.clone(), h * 0.75, LABEL_LAYER_DESCRIPTION, "description"));
    }
    let mut out = Vec::with_capacity(lines.len());
    for (i, (value, height, layer, field)) in lines.into_iter().enumerate() {
        if i > 0 {
            y -= height * 1.4;
        }
        let mut rec = ExtendedDataRecord::new(XDATA_LABEL);
        for v in [&p.number, &p.description, &elevation, &field.to_string()] {
            rec.add_value(XDataValue::String(v.clone()));
        }
        let text = Text::with_value(value, Vector3::new(x, y, 0.0)).with_height(height);
        out.push((EntityType::Text(text), layer, rec));
    }
    out
}

/// `LS_POINTLABEL [NUMBER] [ELEVATION] [DESCRIPTION] | ALL | NONE` — choose
/// which fields label the Land Survey points, each on its own layer
/// (`LS-PTNUM`, `LS-PTELEV`, `LS-PTDESC`), and redraw the labels of the points
/// already in the drawing (replacing the ones a previous run drew). Later
/// imports use the same choice. With no argument, reports it.
fn point_label_cmd(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_POINTLABEL [NUMBER] [ELEVATION] [DESCRIPTION] | ALL | NONE";
    let words: Vec<String> = cmd.split_whitespace().skip(1).map(|w| w.to_ascii_uppercase()).collect();
    let current = crate::state::state().label_fields;
    let fields = if words.is_empty() {
        let on: Vec<&str> = [("number", current.number), ("elevation", current.elevation), ("description", current.description)]
            .iter()
            .filter(|(_, on)| *on)
            .map(|(n, _)| *n)
            .collect();
        host.push_output(&format!(
            "LS_POINTLABEL: points are labelled with {}. {USAGE}",
            if on.is_empty() { "nothing".to_string() } else { on.join(", ") }
        ));
        return;
    } else {
        let mut f = crate::state::LabelFields { number: false, elevation: false, description: false };
        for w in &words {
            match w.as_str() {
                "NUMBER" | "NUM" | "PN" => f.number = true,
                "ELEVATION" | "ELEV" | "Z" => f.elevation = true,
                "DESCRIPTION" | "DESC" | "D" => f.description = true,
                "ALL" => f = crate::state::LabelFields::ALL,
                "NONE" if words.len() == 1 => {}
                _ => {
                    host.push_info(USAGE);
                    return;
                }
            }
        }
        f
    };
    crate::state::state().label_fields = fields;

    // Redraw: the points in the drawing, and the labels drawn for them before.
    let mut points: Vec<(codec::Handle, pnezd::PnezdPoint)> = Vec::new();
    let mut old: Vec<codec::Handle> = Vec::new();
    for e in host.document().entities() {
        if e.common().extended_data.get_record(XDATA_LABEL).is_some() {
            old.push(e.common().handle);
            continue;
        }
        if let (EntityType::Point(p), Some((number, description))) = (e, named_tag(e, XDATA_POINT)) {
            points.push((
                e.common().handle,
                pnezd::PnezdPoint {
                    number,
                    northing: p.location.y,
                    easting: p.location.x,
                    elevation: p.location.z,
                    description,
                },
            ));
        }
    }
    points.sort_by_key(|(h, _)| *h);
    let points: Vec<pnezd::PnezdPoint> = points.into_iter().map(|(_, p)| p).collect();
    host.push_undo("LS_POINTLABEL");
    let removed = old.iter().filter(|&&h| host.remove_entity(h)).count();
    let mut drawn = 0;
    if !points.is_empty() {
        let h = label_height(&points);
        let marker = host.document().header.point_display_size;
        let off = marker * 0.5 + h * 0.3;
        let mut batch = Batch::new();
        for p in &points {
            for (text, layer, rec) in point_labels(p, h, off, fields) {
                batch.add_tagged(text, layer, rec);
                drawn += 1;
            }
        }
        batch.commit(host);
    }
    host.bump_geometry();
    host.set_dirty();
    let on: Vec<&str> = [("number", fields.number), ("elevation", fields.elevation), ("description", fields.description)]
        .iter()
        .filter(|(_, on)| *on)
        .map(|(n, _)| *n)
        .collect();
    host.push_output(&format!(
        "LS_POINTLABEL: {} point(s) labelled with {} ({drawn} label(s)){}.",
        points.len(),
        if on.is_empty() { "nothing".to_string() } else { on.join(", ") },
        if removed > 0 { format!("; replaced {removed} earlier label(s)") } else { String::new() }
    ));
}

/// The Land Survey points in the drawing (entities tagged `LANDSURVEY_POINT`),
/// with their handles, in handle order.
pub(crate) fn survey_points(host: &dyn HostApi) -> Vec<(codec::Handle, pnezd::PnezdPoint)> {
    let mut points: Vec<(codec::Handle, pnezd::PnezdPoint)> = Vec::new();
    for e in host.document().entities() {
        if let (EntityType::Point(p), Some((number, description))) = (e, named_tag(e, XDATA_POINT)) {
            points.push((
                e.common().handle,
                pnezd::PnezdPoint {
                    number,
                    northing: p.location.y,
                    easting: p.location.x,
                    elevation: p.location.z,
                    description,
                },
            ));
        }
    }
    points.sort_by_key(|(h, _)| *h);
    points
}

/// Point labels in the drawing: label handle → the number of its point.
fn label_numbers(host: &dyn HostApi) -> std::collections::HashMap<codec::Handle, String> {
    host.document()
        .entities()
        .filter_map(|e| named_tag(e, XDATA_LABEL).map(|(number, _)| (e.common().handle, number)))
        .collect()
}

/// The survey point an entity stands for: the point itself, or the point a
/// tagged label belongs to (issue #59), so picking or selecting a label works
/// like picking its point.
fn resolve_point<'a>(
    points: &'a [(codec::Handle, pnezd::PnezdPoint)],
    labels: &std::collections::HashMap<codec::Handle, String>,
    handle: codec::Handle,
) -> Option<&'a pnezd::PnezdPoint> {
    if let Some((_, p)) = points.iter().find(|(h, _)| *h == handle) {
        return Some(p);
    }
    let number = labels.get(&handle)?;
    point_by_number(points, number)
}

/// The first point named `number` (exact match after trimming).
pub(crate) fn point_by_number<'a>(
    points: &'a [(codec::Handle, pnezd::PnezdPoint)],
    number: &str,
) -> Option<&'a pnezd::PnezdPoint> {
    let number = number.trim();
    points.iter().map(|(_, p)| p).find(|p| p.number == number)
}

/// The selected entities as survey points (labels resolved to their points),
/// in selection order, each point once.
pub(crate) fn selected_points(host: &dyn HostApi) -> Vec<pnezd::PnezdPoint> {
    let selection = host.selection();
    if selection.is_empty() {
        return Vec::new();
    }
    let points = survey_points(host);
    let labels = label_numbers(host);
    let mut out: Vec<pnezd::PnezdPoint> = Vec::new();
    for h in selection {
        if let Some(p) = resolve_point(&points, &labels, h) {
            if !out.iter().any(|q| q.number == p.number) {
                out.push(p.clone());
            }
        }
    }
    out
}

/// One line describing the inverse from point `a` to point `b`, with the
/// elevation difference.
fn point_inverse_text(a: &pnezd::PnezdPoint, b: &pnezd::PnezdPoint, inv: &cogo::Inverse) -> String {
    format!(
        "{} \u{2192} {}: distance {:.4}, azimuth {:.4}\u{b0}, bearing {}, \u{394}Z {:+.4}",
        a.number,
        b.number,
        inv.distance,
        inv.azimuth_deg,
        cogo::azimuth_to_bearing(inv.azimuth_deg),
        b.elevation - a.elevation
    )
}

/// `LS_INVERSE` — distance and bearing between two points:
/// - `<P1> <P2>` — two point numbers;
/// - `<N1> <E1> <N2> <E2>` — two coordinate pairs;
/// - no arguments with two points (or their labels) selected — those two;
/// - no arguments and nothing selected — pick points in the drawing, each
///   inverse chained from the last pick, Enter to finish (issue #58).
///
/// `draw` draws the line with bearing/distance labels; `anim` writes an
/// animated-SVG explainer.
fn inverse(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_INVERSE <P1> <P2> | <N1> <E1> <N2> <E2> [draw] [anim]  \
                         (no arguments: inverse the two selected points, or pick points)";
    let toks: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    let draw = toks.iter().any(|t| t.eq_ignore_ascii_case("draw"));
    let anim = toks.iter().any(|t| t.eq_ignore_ascii_case("anim"));
    let args: Vec<&str> = toks
        .iter()
        .copied()
        .filter(|t| !t.eq_ignore_ascii_case("draw") && !t.eq_ignore_ascii_case("anim"))
        .collect();

    match args.len() {
        0 => inverse_selected_or_pick(host, draw, anim, USAGE),
        2 => {
            let points = survey_points(host);
            let mut found = Vec::with_capacity(2);
            for number in &args {
                match point_by_number(&points, number) {
                    Some(p) => found.push(p.clone()),
                    None => {
                        host.push_error(&format!(
                            "LS_INVERSE: no Land Survey point numbered \"{number}\" in the drawing. {USAGE}"
                        ));
                        return;
                    }
                }
            }
            inverse_points(host, &found[0], &found[1], draw, anim);
        }
        4 => inverse_coords(host, &args, draw, anim, USAGE),
        n => host.push_error(&format!(
            "LS_INVERSE: expected 2 point numbers or 4 coordinates, got {n} value(s). {USAGE}"
        )),
    }
}

/// `LS_INVERSE` with no point arguments: the two selected points, else an
/// interactive pick.
fn inverse_selected_or_pick(host: &mut dyn HostApi, draw: bool, anim: bool, usage: &str) {
    let selected = selected_points(host);
    match selected.len() {
        2 => inverse_points(host, &selected[0], &selected[1], draw, anim),
        0 => {
            let points = survey_points(host);
            if points.is_empty() {
                host.push_info(&format!("LS_INVERSE: no Land Survey points in the drawing to pick. {usage}"));
                return;
            }
            let labels = label_numbers(host);
            let tolerance = label_height(&points.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>());
            host.start_interactive(Box::new(InversePick::new(points, labels, tolerance, draw)));
        }
        n => host.push_error(&format!(
            "LS_INVERSE: select exactly two Land Survey points (or their labels); {n} selected. {usage}"
        )),
    }
}

/// Inverse between two survey points, reported with their numbers.
fn inverse_points(host: &mut dyn HostApi, a: &pnezd::PnezdPoint, b: &pnezd::PnezdPoint, draw: bool, anim: bool) {
    let inv = cogo::inverse(a.northing, a.easting, b.northing, b.easting);
    host.push_output(&format!("LS_INVERSE: {}", point_inverse_text(a, b, &inv)));
    if draw {
        draw_inverse_line(host, a.easting, a.northing, b.easting, b.northing, &inv);
    }
    if anim {
        let svg = viz::inverse_anim_svg(a.northing, a.easting, b.northing, b.easting);
        write_anim_file(host, "inverse", &svg);
    }
}

/// `LS_INVERSE <N1> <E1> <N2> <E2>` — inverse between two typed coordinates.
fn inverse_coords(host: &mut dyn HostApi, args: &[&str], draw: bool, anim: bool, usage: &str) {
    // Strict: exactly 4 finite coordinates — a lenient parse would let a typo
    // shift the coordinates one slot left.
    let mut nums: Vec<f64> = Vec::with_capacity(4);
    for t in args {
        match t.parse::<f64>() {
            Ok(v) if v.is_finite() => nums.push(v),
            _ => {
                host.push_error(&format!("LS_INVERSE: \"{t}\" is not a finite number. {usage}"));
                return;
            }
        }
    }
    let inv = cogo::inverse(nums[0], nums[1], nums[2], nums[3]);
    host.push_output(&format!(
        "LS_INVERSE: distance {:.4}, azimuth {:.4}\u{b0}, bearing {}",
        inv.distance,
        inv.azimuth_deg,
        cogo::azimuth_to_bearing(inv.azimuth_deg)
    ));
    // `LS_INVERSE <N1> <E1> <N2> <E2> draw` → draw the line with bearing +
    // distance labels positioned by the MSannotate convention.
    if draw {
        // world mapping X = Easting, Y = Northing.
        draw_inverse_line(host, nums[1], nums[0], nums[3], nums[2], &inv);
    }
    // `LS_INVERSE <N1> <E1> <N2> <E2> anim` → export an animated-SVG explainer.
    if anim {
        let svg = viz::inverse_anim_svg(nums[0], nums[1], nums[2], nums[3]);
        write_anim_file(host, "inverse", &svg);
    }
}

/// Interactive `LS_INVERSE`: pick a point (its × or its label), then the
/// next; each pick is inversed from the one before it, so picking around a
/// lot walks its courses. The result shows in the prompt, since an
/// interactive command has no other way to write to the command line. Enter
/// finishes. With `draw`, each course is drawn as it is picked.
///
/// The points are snapshotted when the command starts: the callbacks get no
/// host access to read the drawing.
struct InversePick {
    points: Vec<(codec::Handle, pnezd::PnezdPoint)>,
    labels: std::collections::HashMap<codec::Handle, String>,
    /// A free click within this distance of a point picks that point.
    tolerance: f64,
    draw: bool,
    previous: Option<pnezd::PnezdPoint>,
    /// The last inverse, or why the last pick was refused.
    message: Option<String>,
}

impl InversePick {
    fn new(
        points: Vec<(codec::Handle, pnezd::PnezdPoint)>,
        labels: std::collections::HashMap<codec::Handle, String>,
        tolerance: f64,
        draw: bool,
    ) -> Self {
        InversePick { points, labels, tolerance, draw, previous: None, message: None }
    }

    /// The point nearest a clicked location, if within the tolerance.
    fn nearest(&self, pt: [f64; 3]) -> Option<pnezd::PnezdPoint> {
        self.points
            .iter()
            .map(|(_, p)| (p, (p.easting - pt[0]).hypot(p.northing - pt[1])))
            .filter(|(_, d)| *d <= self.tolerance)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(p, _)| p.clone())
    }

    /// Take a picked point: remember the first, inverse the rest from the one
    /// before.
    fn take(&mut self, picked: Option<pnezd::PnezdPoint>) -> ocs_plugin_api::host::CommandStep {
        use ocs_plugin_api::host::CommandStep;
        let Some(p) = picked else {
            self.message = Some("not a Land Survey point or label".to_string());
            return CommandStep::NeedPoint;
        };
        let Some(prev) = self.previous.replace(p.clone()) else {
            self.message = None;
            return CommandStep::NeedPoint;
        };
        if prev.number == p.number {
            self.message = Some(format!("{} picked twice", p.number));
            return CommandStep::NeedPoint;
        }
        let inv = cogo::inverse(prev.northing, prev.easting, p.northing, p.easting);
        self.message = Some(point_inverse_text(&prev, &p, &inv));
        if self.draw {
            CommandStep::CommitMany(inverse_line_entities(prev.easting, prev.northing, p.easting, p.northing, &inv))
        } else {
            CommandStep::NeedPoint
        }
    }
}

impl ocs_plugin_api::host::InteractiveCommand for InversePick {
    fn prompt(&self) -> String {
        let next = match &self.previous {
            None => "LS_INVERSE: pick the first point (or its label)".to_string(),
            Some(p) => format!("LS_INVERSE: from {}, pick the next point, Enter to finish", p.number),
        };
        match &self.message {
            Some(m) => format!("{m}  |  {next}"),
            None => next,
        }
    }

    fn on_point(&mut self, pt: [f64; 3]) -> ocs_plugin_api::host::CommandStep {
        let picked = self.nearest(pt);
        self.take(picked)
    }

    fn on_enter(&mut self) -> ocs_plugin_api::host::CommandStep {
        ocs_plugin_api::host::CommandStep::Done
    }

    fn needs_object_pick(&self) -> bool {
        true
    }

    fn on_object_pick(&mut self, handle: codec::Handle, pt: [f64; 3]) -> ocs_plugin_api::host::CommandStep {
        let picked = resolve_point(&self.points, &self.labels, handle).cloned().or_else(|| self.nearest(pt));
        self.take(picked)
    }
}

/// Draw a line with bearing + distance labels using the MicroSurvey MSannotate
/// convention (see vault note "Survey label positioning"): both labels at the
/// segment **midpoint**, offset perpendicular to opposite sides (bearing +perp,
/// distance −perp) by ~1 text-height, each rotated to the line and flipped 180°
/// when the line would otherwise read upside-down. For a standalone inverse
/// there is no parcel, so sides are simply left/right (the bearing-outside /
/// distance-inside refinement needs a parcel centroid).
fn draw_inverse_line(host: &mut dyn HostApi, e1: f64, n1: f64, e2: f64, n2: f64, inv: &cogo::Inverse) {
    host.push_undo("LS_INVERSE draw");
    for ent in inverse_line_entities(e1, n1, e2, n2, inv) {
        host.add_entity(ent);
    }
    host.bump_geometry();
    host.set_dirty();
}

/// The line and its bearing/distance labels for [`draw_inverse_line`], with
/// their layers set, ready to add (or to commit from an interactive command).
fn inverse_line_entities(e1: f64, n1: f64, e2: f64, n2: f64, inv: &cogo::Inverse) -> Vec<EntityType> {
    const LAYER: &str = "LS-INVERSE";

    let mut out = Vec::with_capacity(3);
    let mut line = EntityType::Line(Line::from_points(Vector3::new(e1, n1, 0.0), Vector3::new(e2, n2, 0.0)));
    line.common_mut().layer = LAYER.to_string();
    out.push(line);

    let (dx, dy) = (e2 - e1, n2 - n1);
    let (mx, my) = ((e1 + e2) / 2.0, (n1 + n2) / 2.0);
    let line_ang = dy.atan2(dx);

    // Rotation aligned to the line, flipped if it would read upside-down.
    let mut deg = line_ang.to_degrees().rem_euclid(360.0);
    if deg > 90.0 && deg <= 270.0 {
        deg = (deg + 180.0).rem_euclid(360.0);
    }
    let rot = deg.to_radians();

    // Text, layer, colour and size come from the current MicroSurvey
    // bearing/distance styles (LS_LABELSTYLE).
    let (styles, scale, imperial) = {
        let st = crate::state::state();
        (st.label_styles.clone(), st.label_scale, st.label_imperial)
    };
    let (bs, ds) = (styles.bearing(), styles.distance());
    // With a plot scale, size from leroy like MSCAD; without one, ~5% of the
    // line at leroy 60, scaled by each style's leroy.
    let height = |leroy: u32| match scale {
        Some(s) => label_style::leroy_height(leroy, s, !imperial),
        None => (inv.distance / 20.0).max(1.0) * leroy as f64 / 60.0,
    };

    // Work in the TEXT's own frame so spacing is symmetric regardless of the
    // readable-flip. Text is baseline-anchored; glyphs rise from the baseline
    // toward `up` and read along `read`. Put each label's CENTRE at ±(gap+h/2)
    // along `up` (so its body clears the line by `gap` on its side), then step
    // back to the baseline (−h/2 along `up`) and centre it along the line
    // (−half-width along `read`).
    let read = (rot.cos(), rot.sin());
    let up = (-rot.sin(), rot.cos());

    let labels = [
        // bearing, +up side
        (
            label_style::format_bearing(inv.azimuth_deg, bs),
            1.0_f64,
            height(bs.leroy),
            bs.textoffset,
            bs.layername.as_str(),
            bs.color,
        ),
        // distance, −up side
        (
            label_style::format_distance(inv.distance, ds),
            -1.0,
            height(ds.leroy),
            ds.textoffset,
            ds.layername.as_str(),
            ds.color,
        ),
    ];
    for (text, sign, h, offset, layer, color) in labels {
        // MsAnnotate's text offset is the clearance from the line in text heights.
        let d = offset * h + 0.5 * h;
        let half_w = 0.5 * text.chars().count() as f64 * h * 0.6;
        let bx = mx + (sign * d - 0.5 * h) * up.0 - half_w * read.0;
        let by = my + (sign * d - 0.5 * h) * up.1 - half_w * read.1;
        let mut ent = EntityType::Text(
            Text::with_value(text, Vector3::new(bx, by, 0.0))
                .with_height(h)
                .with_rotation(rot),
        );
        ent.common_mut().color = Color::from_index(color);
        ent.common_mut().layer = layer.to_string();
        out.push(ent);
    }
    out
}

/// `LS_LABELSTYLE` — show or change the MicroSurvey label styles used for
/// bearing/distance labels:
/// `LOAD <config.json | job.MSJ folder>`, `BEARING <n>` / `DISTANCE <n>`
/// (1-based style number), `SCALE <n>` / `SCALE OFF` (plot scale 1:n for
/// leroy sizing), `METRIC` / `IMPERIAL`, `RESET`.
fn label_style_cmd(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_LABELSTYLE [LOAD <config.json|job.MSJ>] [BEARING <n>] \
                         [DISTANCE <n>] [SCALE <n>|OFF] [METRIC|IMPERIAL] [RESET]";
    let toks: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    let mut i = 0;
    while i < toks.len() {
        let key = toks[i].to_ascii_uppercase();
        let arg = toks.get(i + 1).copied();
        match key.as_str() {
            "LOAD" => {
                // Paths may contain spaces: LOAD takes the rest of the line.
                let rest = toks[i + 1..].join(" ");
                if rest.is_empty() {
                    host.push_error(USAGE);
                    return;
                }
                let mut path = std::path::PathBuf::from(rest.trim_matches('"'));
                if path.is_dir() {
                    path.push("config.json");
                }
                let loaded = fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|s| LabelStyles::from_msj_config(&s));
                match loaded {
                    Ok(styles) => crate::state::state().label_styles = styles,
                    Err(e) => {
                        host.push_error(&format!(
                            "LS_LABELSTYLE: cannot load {}: {e}",
                            path.display()
                        ));
                        return;
                    }
                }
                i = toks.len();
                continue;
            }
            "BEARING" | "DISTANCE" => {
                let mut st = crate::state::state();
                let count = if key == "BEARING" {
                    st.label_styles.bearingstyles.len()
                } else {
                    st.label_styles.distancestyles.len()
                };
                let Some(n) = arg
                    .and_then(|a| a.parse::<usize>().ok())
                    .filter(|n| (1..=count).contains(n))
                else {
                    drop(st);
                    host.push_error(&format!(
                        "LS_LABELSTYLE: {key} takes a style number 1-{count}."
                    ));
                    return;
                };
                if key == "BEARING" {
                    st.label_styles.bearingstyleindex = n - 1;
                } else {
                    st.label_styles.distancestyleindex = n - 1;
                }
                i += 2;
                continue;
            }
            "SCALE" => {
                let scale = match arg {
                    Some(a) if a.eq_ignore_ascii_case("OFF") => None,
                    Some(a) => match a.trim_start_matches("1:").parse::<f64>() {
                        Ok(v) if v.is_finite() && v > 0.0 => Some(v),
                        _ => {
                            host.push_error("LS_LABELSTYLE: SCALE takes a positive number or OFF.");
                            return;
                        }
                    },
                    None => {
                        host.push_error(USAGE);
                        return;
                    }
                };
                crate::state::state().label_scale = scale;
                i += 2;
                continue;
            }
            "METRIC" => crate::state::state().label_imperial = false,
            "IMPERIAL" => crate::state::state().label_imperial = true,
            "RESET" => {
                let mut st = crate::state::state();
                st.label_styles = LabelStyles::default();
                st.label_scale = None;
                st.label_imperial = false;
            }
            _ => {
                host.push_error(&format!("LS_LABELSTYLE: unknown option \"{}\". {USAGE}", toks[i]));
                return;
            }
        }
        i += 1;
    }

    let st = crate::state::state();
    let (b, d) = (st.label_styles.bearing(), st.label_styles.distance());
    let size = match st.label_scale {
        Some(s) => format!(
            "plot scale 1:{s} ({})",
            if st.label_imperial { "imperial" } else { "metric" }
        ),
        None => "sized to the line (no plot scale)".to_string(),
    };
    let msg = format!(
        "LS_LABELSTYLE: bearing {} (layer {}, leroy {}, rounding {}\"), \
         distance {} (layer {}, leroy {}, {} dp); {size}. Example: {}  {}",
        b.name,
        b.layername,
        b.leroy,
        b.rounding,
        d.name,
        d.layername,
        d.leroy,
        d.decimalplaces,
        label_style::format_bearing(88.0 + 16.0 / 60.0 + 15.0 / 3600.0, b),
        label_style::format_distance(36.0, d),
    );
    drop(st);
    host.push_output(&msg);
}

/// Write an animated-SVG explainer to a temp folder and report the path so the
/// user can open it in a browser (OCS can't play animation in the canvas).
fn write_anim_file(host: &mut dyn HostApi, op: &str, svg: &str) {
    let mut path = std::env::temp_dir();
    path.push("landsurvey-anim");
    let _ = std::fs::create_dir_all(&path);
    path.push(format!("{op}.svg"));
    match std::fs::write(&path, svg) {
        Ok(_) => host.push_output(&format!(
            "LS animation -> {} (open in a browser)",
            path.display()
        )),
        Err(e) => host.push_error(&format!("LS animation: cannot write SVG: {e}")),
    }
}

const SURFACE_USAGE: &str = "Usage: LS_SURFACE [name=<NAME>]  (a TIN from the selected Land Survey \
                             points, or select them) | LS_SURFACE <points.csv|surface.xml> [name=<NAME>]";

/// The name a surface built from drawing points gets without `name=`.
const DEFAULT_SURFACE_NAME: &str = "POINTS";

/// `LS_SURFACE [<file>] [name=<NAME>]` — build a TIN and draw its triangulation
/// as `Line` entities on layer `LS-TIN-<NAME>` (tagged with `LANDSURVEY_SURFACE`
/// XDATA). Reports point/triangle counts and plan area.
///
/// With a PNEZD or LandXML file it builds from the file (named after it). With
/// no file it builds from Land Survey points in the drawing (#89): the selected
/// ones, or, with none selected, the ones the user selects next (Enter builds).
/// Rebuilding a surface of the same name replaces its TIN edges.
fn build_surface(host: &mut dyn HostApi, cmd: &str) {
    let mut rest = first_arg(cmd);
    let mut name: Option<String> = None;
    let mut picked = false;
    loop {
        let (head, word) = match rest.rfind(char::is_whitespace) {
            Some(i) => (rest[..i].trim_end(), &rest[i + 1..]),
            None => ("", rest),
        };
        let lower = word.to_ascii_lowercase();
        if let Some(n) = lower.strip_prefix("name=").filter(|n| !n.is_empty()) {
            name = Some(n.to_ascii_uppercase());
        } else if lower == "picked" {
            picked = true;
        } else {
            break;
        }
        rest = head;
        if rest.is_empty() {
            break;
        }
    }
    let path = rest.trim_matches('"');

    if path.is_empty() {
        surface_from_drawing(host, name.unwrap_or_else(|| DEFAULT_SURFACE_NAME.to_string()), picked);
        return;
    }
    let surf = match read_surface(host, path) {
        Some(s) => s,
        None => return,
    };
    let name = name.unwrap_or_else(|| layer_stem(path));
    store_and_draw_surface(host, surf, &name);
}

/// `LS_SURFACE` without a file: a TIN from Land Survey points in the drawing —
/// those gathered by [`SurfacePick`] (`picked`), else the selected ones, else
/// start [`SurfacePick`] so the user selects them.
fn surface_from_drawing(host: &mut dyn HostApi, name: String, picked: bool) {
    let points = if picked {
        crate::state::state().picked_points.take().unwrap_or_default()
    } else {
        let selected = selected_points(host);
        if selected.is_empty() {
            let all = survey_points(host);
            if all.len() < 3 {
                host.push_info(&format!(
                    "LS_SURFACE: {} Land Survey point(s) in the drawing; a surface needs at least 3. \
                     {SURFACE_USAGE}",
                    all.len()
                ));
                return;
            }
            let labels = label_numbers(host);
            host.start_interactive(Box::new(SurfacePick::new(all, labels, name)));
            return;
        }
        selected
    };
    if let Err(e) = surface_from_points(host, &points, &name) {
        host.push_error(&format!("LS_SURFACE: {e}"));
    }
}

/// Build, draw and keep a TIN named `name` from survey points.
pub(crate) fn surface_from_points(
    host: &mut dyn HostApi,
    points: &[pnezd::PnezdPoint],
    name: &str,
) -> Result<SurfaceStats, String> {
    if points.len() < 3 {
        return Err(format!("{} Land Survey point(s) chosen; a surface needs at least 3.", points.len()));
    }
    let nodes: Vec<[f64; 3]> = points.iter().map(|p| [p.easting, p.northing, p.elevation]).collect();
    let surf = Surface::from_points(&nodes);
    if surf.triangles.is_empty() {
        return Err("the chosen points are all in a line; no triangles to build.".to_string());
    }
    Ok(store_and_draw_surface(host, surf, name))
}

/// What [`store_and_draw_surface`] built.
#[derive(Debug)]
pub(crate) struct SurfaceStats {
    pub name: String,
    pub layer: String,
    pub points: usize,
    pub triangles: usize,
    pub edges: usize,
    /// TIN edges of an earlier surface of the same name that were removed.
    pub replaced_edges: usize,
    pub plan_area: f64,
}

/// Draw `surf` as TIN edges on `LS-TIN-<name>`, replacing the edges of an
/// earlier surface of the same name, and keep it for LS_VOLUME / LS_DATUM /
/// LS_CONTOURS.
fn store_and_draw_surface(host: &mut dyn HostApi, surf: Surface, name: &str) -> SurfaceStats {
    let layer = format!("LS-TIN-{name}");
    host.push_undo("LS_SURFACE");
    let old: Vec<codec::Handle> = host
        .document()
        .entities()
        .filter(|e| matches!(e, EntityType::Line(_)))
        .filter(|e| matches!(surface_tag(e), Some((n, "TIN")) if n.eq_ignore_ascii_case(name)))
        .map(|e| e.common().handle)
        .collect();
    let removed = old.iter().filter(|&&h| host.remove_entity(h)).count();
    let edges = draw_tin(host, &surf, &layer, name);
    host.bump_geometry();
    host.set_dirty();

    let (npts, ntri, area) = (surf.nodes.len(), surf.triangles.len(), surf.area_2d());
    // Retain the surface so LS_VOLUME / LS_DATUM can use it by name later.
    crate::state::state().put_surface(name, surf);
    let replaced = if removed > 0 { format!(" (replaced {removed} old edges)") } else { String::new() };
    host.push_output(&format!(
        "LS_SURFACE: stored \"{name}\" — {npts} pts, {ntri} triangles, {edges} TIN edges on \
         layer {layer}{replaced}; plan area {area:.3}. (Use it in LS_VOLUME / LS_DATUM by name.)"
    ));
    SurfaceStats {
        name: name.to_string(),
        layer,
        points: npts,
        triangles: ntri,
        edges,
        replaced_edges: removed,
        plan_area: area,
    }
}

/// Interactive `LS_SURFACE`: gather a selection of Land Survey points (click
/// or window; a label stands for its point), then Enter builds the surface by
/// dispatching `LS_SURFACE name=<NAME> picked` with the points left in plugin
/// state. The points are snapshotted when the command starts: the callbacks
/// get no host access to read the drawing.
struct SurfacePick {
    points: Vec<(codec::Handle, pnezd::PnezdPoint)>,
    labels: std::collections::HashMap<codec::Handle, String>,
    name: String,
    chosen: Vec<pnezd::PnezdPoint>,
    message: Option<String>,
}

impl SurfacePick {
    fn new(
        points: Vec<(codec::Handle, pnezd::PnezdPoint)>,
        labels: std::collections::HashMap<codec::Handle, String>,
        name: String,
    ) -> Self {
        SurfacePick { points, labels, name, chosen: Vec::new(), message: None }
    }
}

impl ocs_plugin_api::host::InteractiveCommand for SurfacePick {
    fn prompt(&self) -> String {
        let next = if self.chosen.is_empty() {
            format!("LS_SURFACE: select the points for surface {} (click or window), Enter to build", self.name)
        } else {
            format!(
                "LS_SURFACE: {} point(s) for surface {}; select more, or Enter to build",
                self.chosen.len(),
                self.name
            )
        };
        match &self.message {
            Some(m) => format!("{m}  |  {next}"),
            None => next,
        }
    }

    fn on_point(&mut self, _pt: [f64; 3]) -> ocs_plugin_api::host::CommandStep {
        ocs_plugin_api::host::CommandStep::NeedPoint
    }

    fn is_selection_gathering(&self) -> bool {
        true
    }

    fn accepts_drag_selection(&self) -> bool {
        true
    }

    fn on_selection_complete(&mut self, handles: Vec<codec::Handle>) -> ocs_plugin_api::host::CommandStep {
        // `handles` is the whole current selection, so rebuild from it.
        self.chosen.clear();
        for h in handles {
            if let Some(p) = resolve_point(&self.points, &self.labels, h) {
                if !self.chosen.iter().any(|q| q.number == p.number) {
                    self.chosen.push(p.clone());
                }
            }
        }
        self.message = None;
        ocs_plugin_api::host::CommandStep::NeedPoint
    }

    fn on_enter(&mut self) -> ocs_plugin_api::host::CommandStep {
        use ocs_plugin_api::host::CommandStep;
        if self.chosen.len() < 3 {
            self.message = Some(format!("{} point(s) selected; a surface needs at least 3", self.chosen.len()));
            return CommandStep::NeedPoint;
        }
        crate::state::state().picked_points = Some(std::mem::take(&mut self.chosen));
        CommandStep::Dispatch(format!("LS_SURFACE name={} picked", self.name))
    }
}

/// LandXML content kinds, for the `LS_LANDXML` / `LS_LANDXMLOUT` filters.
/// `alignments` covers their profiles and cross sections.
const LANDXML_KINDS: [&str; 5] = ["points", "parcels", "features", "surfaces", "alignments"];

/// Split trailing keywords (case-insensitive, any order) off a command's
/// argument string; the remainder is a path, which may contain spaces.
fn peel_keywords<'a>(rest: &'a str, keywords: &[&str]) -> (&'a str, Vec<String>) {
    let mut path = rest.trim();
    let mut found = Vec::new();
    while let Some(idx) = path.rfind(char::is_whitespace) {
        let word = path[idx + 1..].to_ascii_lowercase();
        if !keywords.contains(&word.as_str()) {
            break;
        }
        found.push(word);
        path = path[..idx].trim_end();
    }
    (path.trim_matches('"'), found)
}

/// `LS_LANDXML <file.xml> [points] [parcels] [features] [surfaces]
/// [alignments] [preview]` (and the host's `LANDXMLIMPORT` verb, OpenCADStudio
/// #157) — import LandXML COGO points (as Land Survey points, like
/// `LS_PNEZD`), parcels (closed LWPolylines on `LS-PARCEL`, labelled with name
/// and area on `LS-PARCEL-LABEL`), plan features (LWPolylines on
/// `LS-FEATURE`), TIN surfaces (`Mesh` on `LS-TIN-<name>`, kept for
/// `LS_VOLUME` / `LS_DATUM`) and alignments (stationed centrelines, with
/// profile and cross-section views drawn below the plan). Naming kinds
/// imports only those; `preview` reports without drawing. Each parcel's area
/// computed from its lines and arcs is checked against the file's `area`.
fn import_landxml(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_LANDXML <file.xml> [points] [parcels] [features] \
                         [surfaces] [alignments] [preview]";
    let mut keywords = LANDXML_KINDS.to_vec();
    keywords.push("preview");
    let (path, flags) = peel_keywords(first_arg(cmd), &keywords);
    if path.is_empty() {
        host.push_info(USAGE);
        return;
    }
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            host.push_error(&format!("LS_LANDXML: cannot read \"{path}\": {e}"));
            return;
        }
    };
    if !landxml::looks_like_landxml(&text) {
        host.push_error(&format!("LS_LANDXML: \"{path}\" does not look like LandXML."));
        return;
    }
    let preview = flags.iter().any(|f| f == "preview");
    let any_kind = flags.iter().any(|f| f != "preview");
    let want = |k: &str| !any_kind || flags.iter().any(|f| f == k);

    let mut doc = landxml::read_document(&text);
    if !want("points") {
        doc.points.clear();
    }
    if !want("parcels") {
        doc.parcels.clear();
    }
    if !want("features") {
        doc.features.clear();
    }
    if !want("surfaces") {
        doc.surfaces.clear();
    }
    if !want("alignments") {
        doc.alignments.clear();
    }
    if doc.points.is_empty()
        && doc.parcels.is_empty()
        && doc.features.is_empty()
        && doc.surfaces.is_empty()
        && doc.alignments.is_empty()
    {
        host.push_error(&format!(
            "LS_LANDXML: no COGO points, parcels, plan features, TIN surfaces or alignments \
             found in \"{path}\"."
        ));
        return;
    }

    // Parcels whose lines and arcs don't enclose the area the file declares.
    let area_mismatch: Vec<String> = doc
        .parcels
        .iter()
        .filter_map(|p| {
            let declared = p.area?;
            let got = landxml::chain_area(&p.segments);
            ((got - declared).abs() > 1e-4 * declared.abs().max(1.0))
                .then(|| format!("{} ({got:.3} vs {declared:.3})", p.name))
        })
        .collect();
    let units = match &doc.units {
        Some(u) => format!(
            "{} ({})",
            if u.linear_unit.is_empty() { "?" } else { &u.linear_unit },
            if u.metric { "metric" } else { "imperial" }
        ),
        None => "not declared".to_string(),
    };
    let summary = format!(
        "{} point(s), {} parcel(s), {} plan feature(s), {} surface(s), {} alignment(s) \
         ({} profile(s), {} cross section(s)); units {units}",
        doc.points.len(),
        doc.parcels.len(),
        doc.features.len(),
        doc.surfaces.len(),
        doc.alignments.len(),
        doc.alignments.iter().map(|a| a.profiles.len()).sum::<usize>(),
        doc.alignments.iter().map(|a| a.cross_sections.len()).sum::<usize>(),
    );

    if preview {
        host.push_output(&format!("LS_LANDXML preview \"{path}\": {summary}."));
    } else {
        host.push_undo("LS_LANDXML import");
        import_landxml_points(host, &doc.points);
        import_landxml_parcels(host, &doc.parcels, doc.units.as_ref());
        for f in &doc.features {
            for (verts, closed) in landxml::chain_polylines(&f.segments) {
                let ent = EntityType::LwPolyline(lwpolyline(&verts, closed));
                tag_named(host, ent, "LS-FEATURE", XDATA_FEATURE, &f.name, &f.desc);
            }
        }
        if !doc.alignments.is_empty() {
            // Views go below everything this import put in plan.
            let mut plan = None;
            for p in &doc.points {
                landxml_draw::bbox_add(&mut plan, [p.easting, p.northing]);
            }
            let chains = doc.parcels.iter().map(|p| &p.segments).chain(doc.features.iter().map(|f| &f.segments));
            for s in chains.flatten() {
                landxml_draw::bbox_add(&mut plan, s.start());
                landxml_draw::bbox_add(&mut plan, s.end());
            }
            let metric = doc.units.as_ref().map_or(true, |u| u.metric);
            landxml_draw::draw_alignments(host, &doc.alignments, metric, plan);
        }
        for ns in &doc.surfaces {
            let layer = format!("LS-TIN-{}", ns.name);
            let mesh = mesh_from_surface(&ns.surface);
            tag_surface(host, EntityType::Mesh(mesh), &layer, &ns.name, "TIN");
            // Retain for LS_VOLUME / LS_DATUM by name (same as LS_SURFACE).
            crate::state::state().put_surface(&ns.name, ns.surface.clone());
        }
        // Re-export in the units the data came in.
        crate::state::state().landxml_units = doc.units.clone();
        host.bump_geometry();
        host.set_dirty();
        let names: Vec<&str> = doc.surfaces.iter().map(|s| s.name.as_str()).collect();
        let tins = if names.is_empty() {
            String::new()
        } else {
            format!(" Surfaces [{}] are available to LS_VOLUME / LS_DATUM.", names.join(", "))
        };
        host.push_output(&format!("LS_LANDXML: imported {summary}.{tins}"));
    }

    if area_mismatch.is_empty() {
        if doc.parcels.iter().any(|p| p.area.is_some()) {
            host.push_output("LS_LANDXML: every parcel's computed area matches the file.");
        }
    } else {
        host.push_error(&format!(
            "LS_LANDXML: {} parcel area(s) differ from the file: {}",
            area_mismatch.len(),
            area_mismatch.join("; ")
        ));
    }
    for w in doc.warnings.iter().take(10) {
        host.push_info(&format!("LS_LANDXML: {w}"));
    }
    if doc.warnings.len() > 10 {
        host.push_info(&format!("LS_LANDXML: … and {} more warning(s)", doc.warnings.len() - 10));
    }
}

/// LandXML COGO points become ordinary Land Survey points. The description
/// leads with the feature code so `LS-PT-<CODE>` layering still works.
/// `LS_RAW <file> [detail] [preview]` (alias `LS_RW5`) — reduce a data
/// collector raw file to coordinates and import the points like `LS_PNEZD`
/// (labels, `LS-PT-<CODE>` layers, `LANDSURVEY_POINT` XDATA). The format is
/// detected from the content: Sokkia SDR (SDR2x / SDR33) or RW5 (FieldGenius,
/// TDS, SurvCE). Each setup's QC is reported: the station coordinates the
/// collector stored against ours, the backsight azimuth, distance and
/// elevation checks, and repeated shots of a point (check shots, face 2).
/// `preview` reports without drawing.
fn import_raw(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_RAW <field.raw|rw5|sdr> [detail] [preview]";
    let (path, flags) = peel_keywords(first_arg(cmd), &["detail", "preview"]);
    if path.is_empty() {
        host.push_info(USAGE);
        return;
    }
    let text = match read_text(path) {
        Ok(t) => t,
        Err(e) => {
            host.push_error(&format!("LS_RAW: cannot read \"{path}\": {e}"));
            return;
        }
    };
    let (format, r) = rw5::reduce_any(&text);
    if r.points.is_empty() {
        host.push_error(&format!(
            "LS_RAW: no points reduced from \"{path}\" ({format}). {}",
            r.warnings.join("; ")
        ));
        return;
    }
    let unit = match r.unit {
        rw5::Unit::Metre => "m",
        rw5::Unit::Feet => "ft",
        rw5::Unit::UsSurveyFoot => "US ft",
    };
    let preview = flags.iter().any(|f| f == "preview");
    if !preview {
        let points: Vec<pnezd::PnezdPoint> = r
            .points
            .iter()
            .map(|p| pnezd::PnezdPoint {
                number: p.name.clone(),
                northing: p.northing,
                easting: p.easting,
                elevation: p.elevation,
                description: p.description.clone(),
            })
            .collect();
        host.push_undo("LS_RAW import");
        draw_survey_points(host, &points, flags.iter().any(|f| f == "detail"));
        host.bump_geometry();
        host.set_dirty();
    }
    host.push_output(&format!(
        "LS_RAW{}: {format} job {} - {} point(s) from {} setup(s), units {unit}.",
        if preview { " preview" } else { "" },
        if r.job.is_empty() { "?" } else { &r.job },
        r.points.len(),
        r.setups.len()
    ));
    for s in &r.setups {
        let mut line = format!(
            "  setup {} -> BS {}",
            s.station,
            s.backsight.as_deref().unwrap_or("-")
        );
        if let Some(d) = s.stored_delta {
            line.push_str(&format!(
                "  stored vs ours dN {} dE {} dZ {}",
                rw5::fmt_delta(d[0]),
                rw5::fmt_delta(d[1]),
                rw5::fmt_delta(d[2])
            ));
        }
        if let Some(a) = s.bs_azimuth_error {
            line.push_str(&format!("  BS azimuth vs coords {a:+.1}\""));
        }
        if let (Some(h), Some(z)) = (s.bs_distance_error, s.bs_elevation_error) {
            line.push_str(&format!(
                "  BS check dHD {} dZ {}",
                rw5::fmt_delta(h),
                rw5::fmt_delta(z)
            ));
        }
        host.push_output(&line);
    }
    for rep in &r.repeats {
        host.push_output(&format!(
            "  repeat of {}: dH {:.4} dZ {} (first observation kept)",
            rep.name,
            rep.dh,
            rw5::fmt_delta(rep.dz)
        ));
    }
    for w in &r.warnings {
        host.push_info(&format!("LS_RAW: {w}"));
    }
}

fn import_landxml_points(host: &mut dyn HostApi, points: &[landxml::CgPoint]) {
    if points.is_empty() {
        return;
    }
    let pts: Vec<pnezd::PnezdPoint> = points
        .iter()
        .map(|p| {
            let description = if p.desc.is_empty() {
                p.code.clone()
            } else if p.code.is_empty() || p.desc.split_whitespace().next() == Some(p.code.as_str()) {
                p.desc.clone()
            } else {
                format!("{} {}", p.code, p.desc)
            };
            pnezd::PnezdPoint {
                number: p.name.clone(),
                northing: p.northing,
                easting: p.easting,
                elevation: p.elevation.unwrap_or(0.0),
                description,
            }
        })
        .collect();
    draw_survey_points(host, &pts, false);
}

/// Parcels become closed LWPolylines (arcs as bulges) on `LS-PARCEL`, tagged
/// `LANDSURVEY_PARCEL [name, desc]`, labelled on `LS-PARCEL-LABEL` with the
/// name and area at the parcel's label point (or its area centroid).
fn import_landxml_parcels(
    host: &mut dyn HostApi,
    parcels: &[landxml::Parcel],
    units: Option<&landxml::Units>,
) {
    // One text height for every lot: ~1/80 of the subdivision's extent.
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for s in parcels.iter().flat_map(|p| &p.segments) {
        for q in [s.start(), s.end()] {
            lo = [lo[0].min(q[0]), lo[1].min(q[1])];
            hi = [hi[0].max(q[0]), hi[1].max(q[1])];
        }
    }
    let h = ((hi[0] - lo[0]).max(hi[1] - lo[1]) / 80.0).max(0.1);

    for p in parcels {
        for (verts, closed) in landxml::chain_polylines(&p.segments) {
            let ent = EntityType::LwPolyline(lwpolyline(&verts, closed));
            tag_named(host, ent, "LS-PARCEL", XDATA_PARCEL, &p.name, &p.desc);
        }
        if p.name.is_empty() {
            continue;
        }
        if let Some(at) = p.center.or_else(|| landxml_draw::chain_centroid(&p.segments)) {
            let area = p.area.unwrap_or_else(|| landxml::chain_area(&p.segments));
            let area = landxml_draw::area_text(area, units);
            landxml_draw::draw_lot_label(host, XDATA_PARCEL, &p.name, &p.desc, &area, at, h);
        }
    }
}

fn lwpolyline(verts: &[(f64, f64, f64)], closed: bool) -> LwPolyline {
    let mut lw = LwPolyline::new();
    for &(x, y, bulge) in verts {
        lw.add_point_with_bulge(Vector2::new(x, y), bulge);
    }
    lw.is_closed = closed;
    lw
}

/// Add `ent` on `layer`, tagged with an `app` record `[name, desc]`.
fn tag_named(
    host: &mut dyn HostApi,
    mut ent: EntityType,
    layer: &str,
    app: &str,
    name: &str,
    desc: &str,
) {
    ent.common_mut().layer = layer.to_string();
    let handle = host.add_entity(ent);
    let mut rec = ExtendedDataRecord::new(app);
    rec.add_value(XDataValue::String(name.to_string()));
    rec.add_value(XDataValue::String(desc.to_string()));
    host.write_record(handle, rec);
}

/// The `[name, desc]` strings of an `app` record on an entity.
fn named_tag(e: &EntityType, app: &str) -> Option<(String, String)> {
    let rec = e.common().extended_data.get_record(app)?;
    let mut strs = rec.values.iter().filter_map(|v| match v {
        XDataValue::String(s) => Some(s.clone()),
        _ => None,
    });
    let name = strs.next()?;
    Some((name, strs.next().unwrap_or_default()))
}

/// `LS_LANDXMLOUT <file.xml> [points] [parcels] [features] [surfaces]
/// [metric|imperial]` — write the drawing's Land Survey points, parcels, plan
/// features and named TIN surfaces as LandXML 1.2.
///
/// Parcels are closed LWPolylines tagged by `LS_LANDXML`, plus any closed
/// LWPolyline on a layer whose name contains PARCEL, LOT, PROPERTY or BOUNDARY
/// (named `Parcel <n>`). Plan features are the LWPolylines `LS_LANDXML` tagged.
/// Units default to those of the last LandXML import, else metric.
fn export_landxml(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_LANDXMLOUT <file.xml> [points] [parcels] [features] \
                         [surfaces] [alignments] [metric|imperial]";
    let mut keywords = LANDXML_KINDS.to_vec();
    keywords.extend(["metric", "imperial"]);
    let (path, flags) = peel_keywords(first_arg(cmd), &keywords);
    if path.is_empty() {
        host.push_info(USAGE);
        return;
    }
    let any_kind = flags.iter().any(|f| LANDXML_KINDS.contains(&f.as_str()));
    let want = |k: &str| !any_kind || flags.iter().any(|f| f == k);

    let mut doc = landxml::LandXmlDoc {
        units: crate::state::state().landxml_units.clone(),
        ..Default::default()
    };
    if flags.iter().any(|f| f == "metric") {
        doc.units = None; // the writer's default
    } else if flags.iter().any(|f| f == "imperial") {
        doc.units = Some(landxml::Units {
            metric: false,
            linear_unit: "USSurveyFoot".to_string(),
        });
    }

    let mut unnamed = 0usize;
    for e in host.document().entities() {
        match e {
            EntityType::Point(p) if want("points") => {
                if let Some((number, description)) = named_tag(e, XDATA_POINT) {
                    let code = description.split_whitespace().next().unwrap_or("").to_string();
                    // A bare code is not repeated as the description.
                    let desc = if description == code { String::new() } else { description };
                    doc.points.push(landxml::CgPoint {
                        name: number,
                        northing: p.location.y,
                        easting: p.location.x,
                        elevation: Some(p.location.z),
                        code,
                        desc,
                    });
                }
            }
            EntityType::Polyline3D(pl) if want("features") => {
                if let Some((name, desc)) = named_tag(e, XDATA_FIGURE) {
                    let verts: Vec<(f64, f64, f64)> =
                        pl.vertices.iter().map(|v| (v.position.x, v.position.y, 0.0)).collect();
                    doc.features.push(landxml::PlanFeature {
                        name,
                        desc,
                        segments: landxml::polyline_segments(&verts, pl.flags.closed),
                    });
                }
            }
            EntityType::LwPolyline(pl) => {
                let verts: Vec<(f64, f64, f64)> = pl
                    .vertices
                    .iter()
                    .map(|v| (v.location.x, v.location.y, v.bulge))
                    .collect();
                // Field-to-finish figures export as plan features too, named
                // by their string.
                if let Some((name, desc)) = named_tag(e, XDATA_FEATURE).or_else(|| named_tag(e, XDATA_FIGURE)) {
                    if want("features") {
                        doc.features.push(landxml::PlanFeature {
                            name,
                            desc,
                            segments: landxml::polyline_segments(&verts, pl.is_closed),
                        });
                    }
                    continue;
                }
                let alignment_part = [
                    landxml_draw::XDATA_ALIGN,
                    landxml_draw::XDATA_PROFILE,
                    landxml_draw::XDATA_XSECT,
                ]
                .iter()
                .any(|app| e.common().extended_data.get_record(app).is_some());
                if alignment_part || !want("parcels") || !pl.is_closed || verts.len() < 3 {
                    continue;
                }
                let (name, desc) = match named_tag(e, XDATA_PARCEL) {
                    Some(t) => t,
                    None => {
                        let layer = e.common().layer.to_ascii_uppercase();
                        if !["PARCEL", "LOT", "PROPERTY", "BOUNDARY"]
                            .iter()
                            .any(|k| layer.contains(k))
                        {
                            continue;
                        }
                        unnamed += 1;
                        (format!("Parcel {unnamed}"), String::new())
                    }
                };
                doc.parcels.push(landxml::Parcel {
                    name,
                    desc,
                    area: None, // computed from the boundary by the writer
                    center: None,
                    segments: landxml::polyline_segments(&verts, true),
                });
            }
            _ => {}
        }
    }
    // Lot label points: where each parcel's name label now sits, else the
    // parcel's area centroid.
    let mut labels: Vec<(String, [f64; 2])> = Vec::new();
    for e in host.document().entities() {
        if let EntityType::Text(t) = e {
            if let Some((name, _)) = named_tag(e, XDATA_PARCEL) {
                labels.push((name, landxml_draw::lot_label_center(t)));
            }
        }
    }
    for p in &mut doc.parcels {
        p.center = labels
            .iter()
            .find(|(n, _)| *n == p.name)
            .map(|(_, c)| *c)
            .or_else(|| landxml_draw::chain_centroid(&p.segments));
    }
    if want("alignments") {
        doc.alignments = landxml_draw::collect_alignments(host.document());
    }
    if want("surfaces") {
        for name in known_surface_names(host) {
            if let Ok(surface) = resolve_named_surface(host, &name) {
                doc.surfaces.push(landxml::NamedSurface { name, surface });
            }
        }
    }
    if doc.points.is_empty()
        && doc.parcels.is_empty()
        && doc.features.is_empty()
        && doc.surfaces.is_empty()
        && doc.alignments.is_empty()
    {
        host.push_error(
            "LS_LANDXMLOUT: nothing to export — no Land Survey points, parcels, \
             plan features, named surfaces or alignments in the drawing.",
        );
        return;
    }

    let (date, time) = utc_now();
    let xml = landxml::write_document(&doc, &date, &time);
    match fs::write(path, xml) {
        Ok(()) => host.push_output(&format!(
            "LS_LANDXMLOUT: wrote {} point(s), {} parcel(s), {} plan feature(s), \
             {} surface(s), {} alignment(s) to \"{path}\" ({}).",
            doc.points.len(),
            doc.parcels.len(),
            doc.features.len(),
            doc.surfaces.len(),
            doc.alignments.len(),
            match &doc.units {
                Some(u) if !u.metric => "imperial",
                _ => "metric",
            }
        )),
        Err(e) => host.push_error(&format!("LS_LANDXMLOUT: cannot write \"{path}\": {e}")),
    }
}

/// Current UTC date and time as `YYYY-MM-DD`, `HH:MM:SS`.
fn utc_now() -> (String, String) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        format!("{y:04}-{m:02}-{d:02}"),
        format!("{:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60),
    )
}

/// Build an `acadrust` `Mesh` from an engine `Surface`: nodes are `[E, N, Z]`
/// (= world `[X, Y, Z]`), triangles index those nodes.
fn mesh_from_surface(surf: &Surface) -> Mesh {
    let verts: Vec<Vector3> =
        surf.nodes.iter().map(|n| Vector3::new(n[0], n[1], n[2])).collect();
    let tris: Vec<(usize, usize, usize)> =
        surf.triangles.iter().map(|t| (t[0], t[1], t[2])).collect();
    Mesh::from_triangles(verts, &tris)
}

/// Inverse of [`mesh_from_surface`]: rebuild an engine `Surface` from a `Mesh`
/// entity's vertices and triangular faces (non-triangles and out-of-range
/// indices are skipped rather than trusted).
fn surface_from_mesh(mesh: &Mesh) -> Surface {
    let nodes: Vec<[f64; 3]> = mesh.vertices.iter().map(|v| [v.x, v.y, v.z]).collect();
    let triangles: Vec<[usize; 3]> = mesh
        .faces
        .iter()
        .filter_map(|f| match f.vertices[..] {
            [a, b, c] if a < nodes.len() && b < nodes.len() && c < nodes.len() => {
                Some([a, b, c])
            }
            _ => None,
        })
        .collect();
    Surface { nodes, triangles }
}


/// `LS_CONTOURS <surface> [minor-interval=0.5] [major-every=5]`.
/// With no arguments, starts the native configuration wizard.
fn draw_contours(host: &mut dyn HostApi, cmd: &str) {
    let args: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    if args.is_empty() {
        let surfaces = known_surface_names(host);
        if surfaces.is_empty() {
            host.push_info("LS_CONTOURS: no existing TIN surfaces are available.");
            return;
        }
        host.start_interactive(Box::new(crate::contour_dialog::ContourDialogCommand::new(
            surfaces,
        )));
        return;
    }
    if args.len() > 3 {
        host.push_info("Usage: LS_CONTOURS <surface> [minor-interval=0.5] [major-every=5]");
        return;
    }
    let interval = match args.get(1).unwrap_or(&"0.5").parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => v,
        _ => { host.push_error("LS_CONTOURS: interval must be positive and finite"); return; }
    };
    let major_every = match args.get(2).unwrap_or(&"5").parse::<i64>() {
        Ok(v) if v > 0 => v,
        _ => { host.push_error("LS_CONTOURS: major-every must be a positive integer"); return; }
    };
    generate_contours(host, args[0], interval, major_every, None);
}

fn apply_contour_dialog(host: &mut dyn HostApi, cmd: &str) {
    let Some(id) = crate::contour_dialog::parse_internal_id(cmd) else {
        host.push_error("LS_CONTOURS: invalid internal wizard command.");
        return;
    };
    let Some(config) = crate::contour_dialog::take_config(id) else {
        host.push_error("LS_CONTOURS: missing, invalid, or already consumed wizard handoff.");
        return;
    };
    // Surface names may contain spaces, so the opaque handoff carries the typed name.
    if let Err(error) = resolve_named_surface(host, &config.surface) {
        host.push_error(&format!(
            "LS_CONTOURS: selected surface is no longer available: {error}"
        ));
        return;
    }
    generate_contours(
        host,
        &config.surface,
        config.minor_interval,
        config.major_every,
        Some((
            config.major_color,
            config.minor_color,
        )),
    );
}

/// Typed entry point shared by the legacy command and the wizard handoff.
fn generate_contours(
    host: &mut dyn HostApi,
    name: &str,
    interval: f64,
    major_every: i64,
    colors: Option<(i16, i16)>,
) {
    if !interval.is_finite() || interval <= 0.0 || major_every <= 0 {
        host.push_error("LS_CONTOURS: invalid contour configuration");
        return;
    }
    let surface = match resolve_named_surface(host, name) {
        Ok(s) => s,
        Err(e) => { host.push_error(&format!("LS_CONTOURS: {e}")); return; }
    };
    if surface.nodes.is_empty() {
        host.push_error("LS_CONTOURS: empty TIN");
        return;
    }
    if surface.nodes.iter().flatten().any(|v| !v.is_finite()) {
        host.push_error("LS_CONTOURS: non-finite TIN node");
        return;
    }
    let min_z = surface.nodes.iter().map(|n| n[2]).fold(f64::INFINITY, f64::min);
    let max_z = surface.nodes.iter().map(|n| n[2]).fold(f64::NEG_INFINITY, f64::max);
    let low = (min_z / interval).ceil();
    let high = (max_z / interval).floor();
    if !low.is_finite() || !high.is_finite()
        || low < i64::MIN as f64 || high >= i64::MAX as f64
        || high - low > 10_000.0
    {
        host.push_error("LS_CONTOURS: invalid elevation range or more than 10000 levels");
        return;
    }
    let mut batch = Batch::new();
    let mut curves = 0usize;
    for k in (low as i64)..=(high as i64) {
        let level = (k as f64) * interval;
        let chains = match landsurvey::contours::contours_at_level(&surface, level) {
            Ok(chains) => chains,
            Err(err) => {
                host.push_error(&format!("LS_CONTOURS: contour geometry error at {level}: {err}; drawing unchanged"));
                return;
            }
        };
        let layer = if k.rem_euclid(major_every) == 0 {
            "LS-CONTOUR-MAJ"
        } else {
            "LS-CONTOUR-MIN"
        };
        for chain in chains {
            if chain.points.len() < 2 { continue; }
            let mut pl = Polyline3D::from_points(chain.points.iter()
                .map(|p| Vector3::new(p[0], p[1], p[2])).collect());
            pl.flags.closed = chain.closed;
            let mut rec = surface_record(name, "CONTOUR");
            rec.add_value(XDataValue::String(format!("{level:.12}")));
            batch.add_tagged(EntityType::Polyline3D(pl), layer, rec);
            curves += 1;
        }
    }
    if batch.len() == 0 {
        host.push_info("LS_CONTOURS: no contour polylines within the TIN's elevation range");
        return;
    }
    // Compute all geometry before changing the document. Only retire existing
    // contours after every new entity has been accepted.
    let old = contour_handles_for_surface(host.document(), name);
    host.push_undo("LS_CONTOURS regenerate");
    let new_handles = batch.commit_with_handles(host);
    if new_handles.len() != curves {
        let removed = new_handles.iter().filter(|&&h| host.remove_entity(h)).count();
        host.bump_geometry();
        host.set_dirty();
        host.push_error(&format!(
            "LS_CONTOURS: incomplete insertion ({}/{}); rolled back {removed}/{} new entities; existing contours untouched.",
            new_handles.len(), curves, new_handles.len()
        ));
        return;
    }
    if let Some((major_aci, minor_aci)) = colors {
        if !set_contour_layer_colors(host, major_aci, minor_aci) {
            let removed = new_handles
                .iter()
                .filter(|&&h| host.remove_entity(h))
                .count();
            host.bump_geometry();
            host.set_dirty();
            host.push_error(&format!(
                "LS_CONTOURS: could not apply selected colors to contour layers; rolled back {removed}/{} new entities; existing contours untouched.",
                new_handles.len()
            ));
            return;
        }
    }
    let removed_old = old.iter().filter(|&&h| host.remove_entity(h)).count();
    host.bump_geometry();
    host.set_dirty();
    if removed_old != old.len() {
        host.push_error(&format!(
            "LS_CONTOURS: inserted {} new curves, but removed only {removed_old}/{} old curves. Review duplicates and use Undo if necessary.",
            new_handles.len(), old.len()
        ));
        return;
    }
    host.push_output(&format!(
        "LS_CONTOURS: drew {} polylines for {name}; replaced {removed_old} previous contours.",
        new_handles.len()
    ));
}

/// Apply only the layer color. Existing linetype, lineweight, visibility,
/// locking, plottability, transparency, and description remain untouched.
fn set_contour_layer_colors(host: &mut dyn HostApi, major_aci: i16, minor_aci: i16) -> bool {
    let layers = [
        ("LS-CONTOUR-MAJ", major_aci),
        ("LS-CONTOUR-MIN", minor_aci),
    ];
    let mut applied: Vec<(&str, Option<Color>)> = Vec::new();
    for (name, aci) in layers {
        let previous = host.document().layers.get(name).map(|layer| layer.color);
        let config = LayerConfig {
            name: name.to_owned(),
            color: Some(Color::from_index(aci)),
            ..LayerConfig::default()
        };
        let succeeded = if previous.is_some() {
            host.modify_layer(config)
        } else {
            host.add_layer(config).is_some()
        };
        if !succeeded {
            host.push_error(&format!("LS_CONTOURS: could not set the color of layer {name}."));
            for (applied_name, old_color) in applied.into_iter().rev() {
                let restored = match old_color {
                    Some(color) => host.modify_layer(LayerConfig {
                        name: applied_name.to_owned(),
                        color: Some(color),
                        ..LayerConfig::default()
                    }),
                    None => host.table_operation(TableOperation::LayerDelete {
                        name: applied_name.to_owned(),
                        erase_objects: false,
                    }).is_ok(),
                };
                if !restored {
                    host.push_error(&format!(
                        "LS_CONTOURS: could not restore layer {applied_name}; use Undo to review partial color changes."
                    ));
                }
            }
            return false;
        }
        applied.push((name, previous));
    }
    true
}

/// `LS_DATUM <surface> <elevation>` — cut/fill of one surface against a
/// horizontal plane. Draws the TIN, the datum contour, and a result label.
fn datum_volume(host: &mut dyn HostApi, cmd: &str) {
    let args: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    if args.len() < 2 {
        host.push_info("Usage: LS_DATUM <surface.csv|xml> <elevation>");
        return;
    }
    let elev: f64 = match args[1].parse() {
        Ok(v) => v,
        Err(_) => {
            host.push_info(&format!("LS_DATUM: elevation must be a number, got \"{}\"", args[1]));
            return;
        }
    };
    let surf = match resolve_named_surface(host, args[0]) {
        Ok(s) => s,
        Err(e) => {
            let avail = known_surface_names(host);
            host.push_error(&format!(
                "LS_DATUM: no surface \"{}\" ({e}). Known surfaces: [{}].",
                args[0],
                avail.join(", ")
            ));
            return;
        }
    };

    let (cf, contour) = surf.cut_fill_to_datum_detailed(elev);
    host.push_output(&format!(
        "LS_DATUM (vs elev {elev}): cut {:.3} (above), fill {:.3} (below), net {:.3} \
         [{} pts, {} triangles].",
        cf.cut,
        cf.fill,
        cf.net,
        surf.nodes.len(),
        surf.triangles.len()
    ));

    host.push_undo("LS_DATUM draw");
    let nt = draw_tin(host, &surf, "LS-TIN-DATUM", "DATUM");
    let mut batch = Batch::new();
    for s in &contour {
        let ent = EntityType::Line(Line::from_points(
            Vector3::new(s[0][0], s[0][1], elev),
            Vector3::new(s[1][0], s[1][1], elev),
        ));
        batch.add_tagged(ent, "LS-DATUM", surface_record("DATUM", "CONTOUR"));
    }
    let nl = batch.commit(host);
    let (minx, maxx, miny, maxy) = surf.extent();
    let height = ((maxx - minx).max(maxy - miny) / 50.0).max(1.0);
    let ent = EntityType::Text(
        Text::with_value(
            format!("ELEV {elev}  CUT {:.2}  FILL {:.2}  NET {:.2}", cf.cut, cf.fill, cf.net),
            Vector3::new((minx + maxx) / 2.0, (miny + maxy) / 2.0, 0.0),
        )
        .with_height(height),
    );
    tag_surface(host, ent, "LS-VOLUME-LABEL", "DATUM", "LABEL");
    host.bump_geometry();
    host.set_dirty();
    host.push_output(&format!(
        "LS_DATUM: drew TIN ({nt} edges), datum contour ({nl} seg), result label."
    ));
}

/// `LS_VOLUME <top.csv> <bottom.csv> [grid_step] [draw]` — earthwork volume
/// between two PNEZD point surfaces. Reports the exact TIN-overlay cut/fill/net
/// and, when a `grid_step` is given, the grid (column) method too. Add the
/// `draw` keyword to draw both TINs, the cut/fill boundary line, and a result
/// label. File-based and command-line-driven so the same two point files can be
/// fed to MicroSurvey / Civil 3D for a ground-truth cross-check. (Paths must not
/// contain spaces.)
fn volume(host: &mut dyn HostApi, cmd: &str) {
    // Tokens: surface names (or file paths) are positional; a bare positive
    // number is the grid step; the literal "draw" turns on drawing.
    let mut names: Vec<String> = Vec::new();
    let mut grid_step: Option<f64> = None;
    let mut draw = false;
    for a in cmd.split_whitespace().skip(1) {
        if a.eq_ignore_ascii_case("draw") {
            draw = true;
        } else if let Ok(v) = a.parse::<f64>() {
            if v > 0.0 {
                grid_step = Some(v);
            }
        } else {
            names.push(a.to_string());
        }
    }

    // Default to the surfaces named "top" and "bottom" built this session.
    let (top_tok, bot_tok) = match names.as_slice() {
        [] => ("top".to_string(), "bottom".to_string()),
        [_one] => {
            host.push_info(
                "Usage: LS_VOLUME [<top> <bottom>] [grid_step] [draw]  — names of \
                 imported surfaces (or file paths); defaults to top/bottom.",
            );
            return;
        }
        [a, b, ..] => (a.clone(), b.clone()),
    };

    let top = match resolve_named_surface(host, &top_tok) {
        Ok(s) => s,
        Err(e) => {
            let avail = known_surface_names(host);
            host.push_error(&format!(
                "LS_VOLUME: no surface \"{top_tok}\" ({e}). Known surfaces: [{}]. \
                 Build Surface first, then click Volume.",
                avail.join(", ")
            ));
            return;
        }
    };
    let bottom = match resolve_named_surface(host, &bot_tok) {
        Ok(s) => s,
        Err(e) => {
            let avail = known_surface_names(host);
            host.push_error(&format!(
                "LS_VOLUME: no surface \"{bot_tok}\" ({e}). Known surfaces: [{}].",
                avail.join(", ")
            ));
            return;
        }
    };

    host.push_output(&format!("LS_VOLUME: {top_tok} (top) minus {bot_tok} (bottom)."));
    let detailed = surface::composite_cut_fill_detailed(&top, &bottom);
    let cf = detailed.cut_fill;
    host.push_output(&format!(
        "LS_VOLUME (exact TIN overlay): cut {:.3}, fill {:.3}, net {:.3} \
         [top {} pts, bottom {} pts].",
        cf.cut,
        cf.fill,
        cf.net,
        top.nodes.len(),
        bottom.nodes.len()
    ));

    if let Some(step) = grid_step {
        let g = surface::grid_cut_fill(&top, &bottom, step);
        host.push_output(&format!(
            "LS_VOLUME (grid @ {:.3}): cut {:.3}, fill {:.3}, net {:.3}, \
             plan area {:.3}, {} cells.",
            step, g.cut, g.fill, g.net, g.plan_area, g.n_cells
        ));
    }

    if draw {
        host.push_undo("LS_VOLUME draw");
        let nt = draw_tin(host, &top, "LS-TIN-TOP", "TOP");
        let nb = draw_tin(host, &bottom, "LS-TIN-BOTTOM", "BOTTOM");
        let nl = draw_segments(host, &detailed.cutfill_line, "LS-CUTFILL", "CUTFILL");
        draw_volume_label(host, &top, &cf);
        host.bump_geometry();
        host.set_dirty();
        host.push_output(&format!(
            "LS_VOLUME: drew TOP TIN ({nt} edges), BOTTOM TIN ({nb} edges), \
             cut/fill line ({nl} seg), result label."
        ));
    }
}

/// Read a surface from a file, auto-detecting LandXML (a TIN with explicit
/// faces) vs a PNEZD point file (triangulated here). Nodes map X=Easting,
/// Y=Northing, Z=Elevation. Pure — returns `Err(message)` rather than touching
/// the host, so it composes into both the reporting and resolving paths.
fn read_surface_quiet(path: &str) -> Result<Surface, String> {
    let text = read_text(path).map_err(|e| format!("cannot read \"{path}\": {e}"))?;
    if landxml::looks_like_landxml(&text) {
        return landxml::read_first_surface(&text)
            .map(|ns| ns.surface)
            .ok_or_else(|| format!("no TIN surface in LandXML \"{path}\""));
    }
    let outcome = pnezd::parse(&text);
    if outcome.points.len() < 3 {
        return Err(format!(
            "\"{path}\" has {} usable point(s); need at least 3 for a surface",
            outcome.points.len()
        ));
    }
    let nodes: Vec<[f64; 3]> = outcome
        .points
        .iter()
        .map(|p| [p.easting, p.northing, p.elevation])
        .collect();
    Ok(Surface::from_points(&nodes))
}

/// Read a surface from a file, reporting any error to the host console.
fn read_surface(host: &mut dyn HostApi, path: &str) -> Option<Surface> {
    match read_surface_quiet(path) {
        Ok(s) => Some(s),
        Err(e) => {
            host.push_error(&format!("LandSurvey: {e}"));
            None
        }
    }
}

/// Resolve a token to a surface: first a surface built/imported this session
/// (by name, case-insensitive), then tagged geometry already in the drawing
/// (so names survive DWG save/reopen — see [`find_surface_in_document`]),
/// otherwise a file path. Lets commands operate on already-imported surfaces
/// without re-entering coordinates.
fn resolve_named_surface(host: &mut dyn HostApi, token: &str) -> Result<Surface, String> {
    {
        let st = crate::state::state();
        if let Some(s) = st.get_surface(token) {
            return Ok(s.clone());
        }
    }
    if let Some((name, surf)) = find_surface_in_document(host.document(), token) {
        // Cache under the canonical tagged name so later commands skip the scan.
        let mut st = crate::state::state();
        st.put_surface(&name, surf.clone());
        return Ok(surf);
    }
    read_surface_quiet(token)
}

/// The `LANDSURVEY_SURFACE` tag on an entity, as `(name, kind)`, if present.
fn surface_tag(e: &EntityType) -> Option<(&str, &str)> {
    let rec = e.common().extended_data.get_record(XDATA_SURFACE)?;
    let mut strs = rec.values.iter().filter_map(|v| match v {
        XDataValue::String(s) => Some(s.as_str()),
        _ => None,
    });
    Some((strs.next()?, strs.next()?))
}

/// Collect only contour polylines owned by a named surface.
fn contour_handles_for_surface(doc: &codec::CadDocument, name: &str) -> Vec<codec::Handle> {
    doc.entities()
        .filter(|e| matches!(e, EntityType::Polyline3D(_)))
        .filter(|e| matches!(surface_tag(e), Some((tag, "CONTOUR")) if tag.eq_ignore_ascii_case(name)))
        .map(|e| e.common().handle)
        .collect()
}

/// Rebuild the surface named `token` from tagged geometry in the drawing.
/// Returns the canonical tagged name with the surface.
///
/// Two sources, matching what the import paths draw:
/// * a `Mesh` tagged `[name, "TIN"]` (`LS_LANDXML`) — vertices/faces are the
///   exact surface geometry;
/// * TIN-edge `Line`s tagged `[name, "TIN"]` (`LS_SURFACE` / `draw_tin`) — the
///   unique endpoints re-triangulated with [`Surface::from_points`], the same
///   Delaunay builder that produced them, which reproduces the original TIN.
fn find_surface_in_document(doc: &codec::CadDocument, token: &str) -> Option<(String, Surface)> {
    // Pass 1: exact geometry from a tagged Mesh.
    for e in doc.entities() {
        let EntityType::Mesh(m) = e else { continue };
        match surface_tag(e) {
            Some((name, "TIN")) if name.eq_ignore_ascii_case(token) => {
                let surf = surface_from_mesh(m);
                if !surf.nodes.is_empty() && !surf.triangles.is_empty() {
                    return Some((name.to_string(), surf));
                }
            }
            _ => {}
        }
    }

    // Pass 2: unique endpoints of the tagged TIN edges.
    let mut canonical: Option<String> = None;
    let mut seen: std::collections::HashSet<[u64; 3]> = std::collections::HashSet::new();
    let mut nodes: Vec<[f64; 3]> = Vec::new();
    for e in doc.entities() {
        let EntityType::Line(l) = e else { continue };
        match surface_tag(e) {
            Some((name, "TIN")) if name.eq_ignore_ascii_case(token) => {
                canonical.get_or_insert_with(|| name.to_string());
                for p in [l.start, l.end] {
                    // Endpoints repeat bit-exactly across shared edges.
                    if seen.insert([p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]) {
                        nodes.push([p.x, p.y, p.z]);
                    }
                }
            }
            _ => {}
        }
    }
    if nodes.len() >= 3 {
        let surf = Surface::from_points(&nodes);
        if !surf.triangles.is_empty() {
            return Some((canonical.unwrap_or_else(|| token.to_string()), surf));
        }
    }
    None
}

/// Names of surfaces available by name — those stored this session plus those
/// recoverable from tagged drawing geometry — for "did you mean" messages.
fn known_surface_names(host: &mut dyn HostApi) -> Vec<String> {
    let mut names: Vec<String> = {
        let st = crate::state::state();
        st.surface_names().iter().map(|s| s.to_string()).collect()
    };
    for e in host.document().entities() {
        if let Some((name, "TIN")) = surface_tag(e) {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// Uppercased file stem of `path`, used as a surface name / layer suffix.
fn layer_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "SURFACE".to_string())
}

/// Draw a surface's unique TIN edges as 3-D `Line` entities on `layer`, each
/// tagged `LANDSURVEY_SURFACE [name, "TIN"]`. Returns the edge count.
fn draw_tin(host: &mut dyn HostApi, surf: &Surface, layer: &str, name: &str) -> usize {
    let mut batch = Batch::new();
    for e in surf.edges() {
        let a = surf.nodes[e[0]];
        let b = surf.nodes[e[1]];
        let ent = EntityType::Line(Line::from_points(
            Vector3::new(a[0], a[1], a[2]),
            Vector3::new(b[0], b[1], b[2]),
        ));
        batch.add_tagged(ent, layer, surface_record(name, "TIN"));
    }
    batch.commit(host)
}

/// Draw plan-view 2-D segments (e.g. the cut/fill boundary) on `layer`.
fn draw_segments(
    host: &mut dyn HostApi,
    segs: &[[[f64; 2]; 2]],
    layer: &str,
    name: &str,
) -> usize {
    let mut batch = Batch::new();
    for s in segs {
        let ent = EntityType::Line(Line::from_points(
            Vector3::new(s[0][0], s[0][1], 0.0),
            Vector3::new(s[1][0], s[1][1], 0.0),
        ));
        batch.add_tagged(ent, layer, surface_record(name, "CUTFILL"));
    }
    batch.commit(host)
}

/// Place a result label (cut/fill/net) at the centre of the top surface's
/// extent, sized relative to the surface so it is legible at any scale.
fn draw_volume_label(host: &mut dyn HostApi, top: &Surface, cf: &surface::CutFill) {
    let (minx, maxx, miny, maxy) = top.extent();
    let cx = (minx + maxx) / 2.0;
    let cy = (miny + maxy) / 2.0;
    let height = ((maxx - minx).max(maxy - miny) / 50.0).max(1.0);
    let label = format!("CUT {:.2}  FILL {:.2}  NET {:.2}", cf.cut, cf.fill, cf.net);
    let ent = EntityType::Text(
        Text::with_value(label, Vector3::new(cx, cy, 0.0)).with_height(height),
    );
    tag_surface(host, ent, "LS-VOLUME-LABEL", "VOLUME", "LABEL");
}

/// Set the layer, add the entity, and tag it with `LANDSURVEY_SURFACE`
/// `[name, kind]` (via `write_record`, which registers the APPID for round-trip).
fn tag_surface(host: &mut dyn HostApi, mut ent: EntityType, layer: &str, name: &str, kind: &str) {
    ent.common_mut().layer = layer.to_string();
    let handle = host.add_entity(ent);
    host.write_record(handle, surface_record(name, kind));
}

/// A `LANDSURVEY_SURFACE [name, kind]` record.
fn surface_record(name: &str, kind: &str) -> ExtendedDataRecord {
    let mut rec = ExtendedDataRecord::new(XDATA_SURFACE);
    rec.add_value(XDataValue::String(name.to_string()));
    rec.add_value(XDataValue::String(kind.to_string()));
    rec
}

/// `LS_RTS <baseN> <baseE> <rot_deg> <scale> [<toN> <toE>]` — Rotate/Translate/
/// Scale every entity in the drawing about a base point (CCW+ rotation). With a
/// `<toN> <toE>` the base is moved there (translation); omit it to rotate/scale
/// in place. Implemented as translate(-base) -> scale -> rotate -> translate(+to),
/// which reproduces the engine's `Conformal::from_base_swing`.
fn rts(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_RTS <baseN> <baseE> <rot_deg> <scale> [<toN> <toE>]";
    let toks: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    if toks.is_empty() {
        host.push_info(USAGE);
        return;
    }
    // Strict: this command transforms EVERY entity in the drawing, so a typo
    // must be an error — the old lenient parse dropped the bad token and
    // silently shifted the remaining arguments one slot left.
    if toks.len() != 4 && toks.len() != 6 {
        host.push_error(&format!(
            "LS_RTS: expected 4 or 6 arguments, got {}. {USAGE}",
            toks.len()
        ));
        return;
    }
    let mut nums = Vec::with_capacity(toks.len());
    for t in &toks {
        match t.parse::<f64>() {
            Ok(v) if v.is_finite() => nums.push(v),
            _ => {
                host.push_error(&format!("LS_RTS: \"{t}\" is not a finite number. {USAGE}"));
                return;
            }
        }
    }
    let (bn, be, rot_deg, scale) = (nums[0], nums[1], nums[2], nums[3]);
    if scale <= 0.0 {
        host.push_error(&format!("LS_RTS: scale must be positive, got {scale}."));
        return;
    }
    let (tn, te) = if nums.len() == 6 { (nums[4], nums[5]) } else { (bn, be) };
    let rot = rot_deg.to_radians();

    // Check before push_undo: an empty drawing must not leave a stray undo
    // entry that makes the user's next Ctrl-Z appear to do nothing.
    if host.document().entities().next().is_none() {
        host.push_info("LS_RTS: no entities in the drawing to transform.");
        return;
    }
    host.push_undo("LS_RTS");
    // Out-of-process, document_mut() is a local snapshot (OCS #250): transform
    // a clone of each entity and push it back through update_entity, which is
    // an RPC that mutates the real host document in place (handle preserved).
    let snapshot: Vec<EntityType> = host.document().entities().cloned().collect();
    let mut count = 0usize;
    for mut ent in snapshot {
        let e = ent.as_entity_mut();
        // base -> origin, scale + rotate about origin, then origin -> destination.
        e.translate(Vector3::new(-be, -bn, 0.0));
        e.apply_scaling(scale);
        e.apply_rotation(Vector3::new(0.0, 0.0, 1.0), rot);
        e.translate(Vector3::new(te, tn, 0.0));
        if host.update_entity(ent) {
            count += 1;
        }
    }
    host.bump_geometry();
    host.set_dirty();
    let plural = if count == 1 { "entity" } else { "entities" };
    host.push_output(&format!(
        "LS_RTS: transformed {count} {plural} — rot {rot_deg}\u{b0} CCW+, scale {scale}, \
         base ({bn},{be}) -> ({tn},{te})."
    ));
}

const HELMERT_USAGE: &str = "Usage: LS_HELMERT [<src>=<dst> ...] [apply|stages|anim|teach]  (pairs of \
                             Land Survey point numbers, e.g. 1=101 2=102; none: pick each source point \
                             then its target) | LS_HELMERT <pairs_file> [mode]  (lines: srcN, srcE, dstN, \
                             dstE). 'stages' draws the steps, 'apply' transforms the drawing, \
                             'anim'/'teach' export an animated SVG explainer";

/// `LS_HELMERT [pairs] [apply|stages|anim|teach]` — least-squares 2-D
/// conformal (Helmert) fit from control pairs. Reports the transform, per-pair
/// residuals and RMS. The pairs come from Land Survey points in the drawing
/// (#89) — typed as `<src>=<dst>` point numbers, or, with none given, picked
/// source then target — or from a file of `srcN, srcE, dstN, dstE` lines.
///
/// `apply` transforms every entity in the drawing by the fit; with pairs from
/// the drawing, the target points and their labels stay where they are.
fn helmert(host: &mut dyn HostApi, cmd: &str) {
    let rest = first_arg(cmd);
    // A trailing mode keyword (a path may contain spaces, so strip from the end).
    let (body, mode) = match rest.rfind(char::is_whitespace).map(|i| (&rest[..i], &rest[i + 1..])) {
        Some((head, word)) if is_helmert_mode(word) => (head.trim(), word.to_ascii_lowercase()),
        _ if is_helmert_mode(rest) => ("", rest.to_ascii_lowercase()),
        _ => (rest, String::new()),
    };
    // Control pairs `((srcE, srcN), (dstE, dstN))`, with each pair's point
    // numbers when they come from the drawing.
    let (pairs, numbers): ControlPairs =
        if body.eq_ignore_ascii_case("picked") {
            let picked = crate::state::state().picked_pairs.take().unwrap_or_default();
            point_pairs(&picked)
        } else if body.is_empty() {
            let points = survey_points(host);
            if points.len() < 2 {
                host.push_info(&format!(
                    "LS_HELMERT: {} Land Survey point(s) in the drawing to pick from. {HELMERT_USAGE}",
                    points.len()
                ));
                return;
            }
            let labels = label_numbers(host);
            let tolerance = label_height(&points.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>());
            host.start_interactive(Box::new(HelmertPick::new(points, labels, tolerance, mode)));
            return;
        } else if !std::path::Path::new(body).exists() && body.split_whitespace().all(|t| t.contains('=')) {
            let points = survey_points(host);
            let mut picked = Vec::new();
            for tok in body.split_whitespace() {
                let (src, dst) = tok.split_once('=').unwrap_or((tok, ""));
                let mut find = |number: &str| match point_by_number(&points, number) {
                    Some(p) => Some(p.clone()),
                    None => {
                        host.push_error(&format!(
                            "LS_HELMERT: no Land Survey point numbered \"{number}\" in the drawing \
                             (pair \"{tok}\"). {HELMERT_USAGE}"
                        ));
                        None
                    }
                };
                let (Some(s), Some(d)) = (find(src), find(dst)) else { return };
                if s.number == d.number {
                    host.push_error(&format!("LS_HELMERT: pair \"{tok}\" maps a point onto itself."));
                    return;
                }
                picked.push((s, d));
            }
            point_pairs(&picked)
        } else {
            let text = match read_text(body) {
                Ok(t) => t,
                Err(e) => {
                    host.push_error(&format!("LS_HELMERT: cannot read \"{body}\": {e}. {HELMERT_USAGE}"));
                    return;
                }
            };
            match transform::parse_control_pairs(&text) {
                Ok(p) => (p, Vec::new()),
                Err(e) => {
                    host.push_error(&format!("LS_HELMERT: \"{body}\": {e}"));
                    return;
                }
            }
        };
    if let Err(e) = helmert_fit(host, &pairs, &numbers, &mode) {
        host.push_error(&format!("LS_HELMERT: {e}"));
    }
}

/// What [`helmert_fit`] found and did.
#[derive(Debug)]
pub(crate) struct HelmertOutcome {
    pub scale: f64,
    /// Counter-clockwise, degrees.
    pub rotation_deg: f64,
    /// `(E, N)` translation.
    pub translation: (f64, f64),
    pub rms: f64,
    pub max_residual: f64,
    pub residuals: Vec<f64>,
    /// Entities moved by `apply`, when applied.
    pub applied: Option<usize>,
    /// Target points (with their labels) `apply` left in place.
    pub kept_targets: usize,
    /// Entities drawn by `stages`, when drawn.
    pub stage_entities: Option<usize>,
}

/// Fit a Helmert transform to `pairs`, report it, and carry out `mode`
/// (`apply`, `stages`, `anim`, `teach` or empty). `numbers` holds each pair's
/// source and target point numbers when the pairs come from the drawing.
pub(crate) fn helmert_fit(
    host: &mut dyn HostApi,
    pairs: &[ControlPair],
    numbers: &[(String, String)],
    mode: &str,
) -> Result<HelmertOutcome, String> {
    let apply = mode == "apply";
    let stages = mode == "stages";
    let teach = mode == "teach";
    let anim = teach || mode == "anim";
    if pairs.len() < 2 {
        return Err(format!("{} control pair(s); need at least 2.", pairs.len()));
    }
    let steps = transform::helmert_fit_explained(pairs).map_err(|e| e.to_string())?;
    let t = steps.transform;
    let (res, rms) = transform::fit_residuals(&t, pairs);
    let max = res.iter().cloned().fold(0.0_f64, f64::max);

    // The fit, as 7 explicit steps.
    host.push_output("LS_HELMERT — 2D 4-parameter conformal (Rotate/Translate/Scale):");
    host.push_output(&format!(
        "  step 1  source centroid : E {:.4}, N {:.4}",
        steps.src_centroid.0, steps.src_centroid.1
    ));
    host.push_output(&format!(
        "  step 2  target centroid : E {:.4}, N {:.4}",
        steps.dst_centroid.0, steps.dst_centroid.1
    ));
    host.push_output(&format!(
        "  step 3  cross-cov sums  : Sxx {:.4}, Sxy {:.4}, S|d|^2 {:.4}",
        steps.sxx, steps.sxy, steps.sum_sq
    ));
    host.push_output(&format!("  step 4  scale  s        : {:.8}", steps.scale()));
    host.push_output(&format!("  step 5  rotation theta  : {:.6}\u{b0} CCW+", steps.rotation_deg()));
    host.push_output(&format!("  step 6  translation     : E {:.4}, N {:.4}", t.c, t.d));
    host.push_output(&format!(
        "  step 7  residuals       : RMS {:.5}, max {:.5}  ({} pairs)",
        rms, max, pairs.len()
    ));
    for (i, r) in res.iter().enumerate().take(12) {
        match numbers.get(i) {
            Some((src, dst)) => host.push_output(&format!("            pair {:>2} ({src} \u{2192} {dst}): {:.5}", i + 1, r)),
            None => host.push_output(&format!("            pair {:>2}: {:.5}", i + 1, r)),
        }
    }

    let mut outcome = HelmertOutcome {
        scale: t.scale(),
        rotation_deg: t.rotation_deg(),
        translation: (t.c, t.d),
        rms,
        max_residual: max,
        residuals: res.clone(),
        applied: None,
        kept_targets: 0,
        stage_entities: None,
    };
    if stages {
        host.push_undo("LS_HELMERT stages");
        let n = draw_helmert_stages(host, &steps, pairs, max);
        outcome.stage_entities = Some(n);
        host.bump_geometry();
        host.set_dirty();
        host.push_output(&format!(
            "LS_HELMERT: drew {n} stage entities (layers LS-HMT-0-SRC..3-FINAL, TARGET, RESID, PATH)."
        ));
    }

    if anim {
        match viz::helmert_anim_svg(pairs, teach) {
            Ok(svg) => write_anim_file(host, "helmert", &svg),
            Err(e) => host.push_error(&format!("LS_HELMERT: {e}")),
        }
    }

    if apply {
        let scale = t.scale();
        let rot = t.rotation_deg().to_radians();
        host.push_undo("LS_HELMERT apply");
        // Same snapshot + update_entity pattern as LS_RTS (OCS #250).
        // Pairs from the drawing: the targets are the control, so they and
        // their labels stay put.
        let targets: std::collections::HashSet<&str> = numbers.iter().map(|(_, d)| d.as_str()).collect();
        let fixed: std::collections::HashSet<codec::Handle> = if targets.is_empty() {
            Default::default()
        } else {
            let points = survey_points(host);
            let labels = label_numbers(host);
            points
                .iter()
                .filter(|(_, p)| targets.contains(p.number.as_str()))
                .map(|(h, _)| *h)
                .chain(labels.iter().filter(|(_, n)| targets.contains(n.as_str())).map(|(h, _)| *h))
                .collect()
        };
        let snapshot: Vec<EntityType> = host
            .document()
            .entities()
            .filter(|e| !fixed.contains(&e.common().handle))
            .cloned()
            .collect();
        let mut count = 0usize;
        for mut ent in snapshot {
            let e = ent.as_entity_mut();
            // E' = s*R*(E,N) + (c,d): scale & rotate about origin, then translate.
            e.apply_scaling(scale);
            e.apply_rotation(Vector3::new(0.0, 0.0, 1.0), rot);
            e.translate(Vector3::new(t.c, t.d, 0.0));
            if host.update_entity(ent) {
                count += 1;
            }
        }
        host.bump_geometry();
        host.set_dirty();
        let kept = if fixed.is_empty() {
            String::new()
        } else {
            format!("; {} target point(s) and their labels left in place", targets.len())
        };
        host.push_output(&format!(
            "LS_HELMERT: applied fit to {count} entit{}{kept}.",
            if count == 1 { "y" } else { "ies" }
        ));
        outcome.applied = Some(count);
        outcome.kept_targets = if fixed.is_empty() { 0 } else { targets.len() };
    }
    Ok(outcome)
}

/// Control pairs `((srcE, srcN), (dstE, dstN))`, with each pair's source and
/// target point numbers when they come from the drawing (empty from a file).
type ControlPairs = (Vec<ControlPair>, Vec<(String, String)>);

/// One control pair `((srcE, srcN), (dstE, dstN))`.
pub(crate) type ControlPair = ((f64, f64), (f64, f64));

/// An `LS_HELMERT` mode keyword.
fn is_helmert_mode(word: &str) -> bool {
    ["apply", "stages", "anim", "teach"].iter().any(|m| word.eq_ignore_ascii_case(m))
}

/// Source → target survey points as control pairs `((srcE, srcN), (dstE,
/// dstN))`, with each pair's point numbers.
fn point_pairs(
    picked: &[(pnezd::PnezdPoint, pnezd::PnezdPoint)],
) -> ControlPairs {
    picked
        .iter()
        .map(|(s, d)| {
            (((s.easting, s.northing), (d.easting, d.northing)), (s.number.clone(), d.number.clone()))
        })
        .unzip()
}

/// Interactive `LS_HELMERT`: pick a source point (its × or its label), then
/// the target it should land on, and repeat; Enter, with at least two pairs,
/// dispatches `LS_HELMERT picked [mode]` with the pairs left in plugin state.
/// The points are snapshotted when the command starts: the callbacks get no
/// host access to read the drawing.
struct HelmertPick {
    points: Vec<(codec::Handle, pnezd::PnezdPoint)>,
    labels: std::collections::HashMap<codec::Handle, String>,
    /// A free click within this distance of a point picks that point.
    tolerance: f64,
    /// The mode keyword to pass on (`apply`, `stages`, ...), or empty.
    mode: String,
    source: Option<pnezd::PnezdPoint>,
    pairs: Vec<(pnezd::PnezdPoint, pnezd::PnezdPoint)>,
    message: Option<String>,
}

impl HelmertPick {
    fn new(
        points: Vec<(codec::Handle, pnezd::PnezdPoint)>,
        labels: std::collections::HashMap<codec::Handle, String>,
        tolerance: f64,
        mode: String,
    ) -> Self {
        HelmertPick { points, labels, tolerance, mode, source: None, pairs: Vec::new(), message: None }
    }

    /// The point nearest a clicked location, if within the tolerance.
    fn nearest(&self, pt: [f64; 3]) -> Option<pnezd::PnezdPoint> {
        self.points
            .iter()
            .map(|(_, p)| (p, (p.easting - pt[0]).hypot(p.northing - pt[1])))
            .filter(|(_, d)| *d <= self.tolerance)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(p, _)| p.clone())
    }

    fn take(&mut self, picked: Option<pnezd::PnezdPoint>) -> ocs_plugin_api::host::CommandStep {
        let Some(p) = picked else {
            self.message = Some("not a Land Survey point or label".to_string());
            return ocs_plugin_api::host::CommandStep::NeedPoint;
        };
        match self.source.take() {
            None => {
                self.message = None;
                self.source = Some(p);
            }
            Some(src) if src.number == p.number => {
                self.message = Some(format!("{} is the source; pick a different target", p.number));
                self.source = Some(src);
            }
            Some(src) => {
                self.message = Some(format!("pair {}: {} \u{2192} {}", self.pairs.len() + 1, src.number, p.number));
                self.pairs.push((src, p));
            }
        }
        ocs_plugin_api::host::CommandStep::NeedPoint
    }
}

impl ocs_plugin_api::host::InteractiveCommand for HelmertPick {
    fn prompt(&self) -> String {
        let next = match &self.source {
            Some(src) => format!("LS_HELMERT: pick the target point for {}", src.number),
            None if self.pairs.len() >= 2 => format!(
                "LS_HELMERT: pick source point {} (the point to move), or Enter to fit {} pairs",
                self.pairs.len() + 1,
                self.pairs.len()
            ),
            None => format!("LS_HELMERT: pick source point {} (the point to move)", self.pairs.len() + 1),
        };
        match &self.message {
            Some(m) => format!("{m}  |  {next}"),
            None => next,
        }
    }

    fn on_point(&mut self, pt: [f64; 3]) -> ocs_plugin_api::host::CommandStep {
        let picked = self.nearest(pt);
        self.take(picked)
    }

    fn on_enter(&mut self) -> ocs_plugin_api::host::CommandStep {
        use ocs_plugin_api::host::CommandStep;
        if self.pairs.len() < 2 {
            self.message = Some(format!("{} pair(s) picked; the fit needs at least 2", self.pairs.len()));
            return CommandStep::NeedPoint;
        }
        crate::state::state().picked_pairs = Some(std::mem::take(&mut self.pairs));
        CommandStep::Dispatch(format!("LS_HELMERT picked {}", self.mode).trim_end().to_string())
    }

    fn needs_object_pick(&self) -> bool {
        true
    }

    fn on_object_pick(&mut self, handle: codec::Handle, pt: [f64; 3]) -> ocs_plugin_api::host::CommandStep {
        let picked = resolve_point(&self.points, &self.labels, handle).cloned().or_else(|| self.nearest(pt));
        self.take(picked)
    }
}

const RESECT_USAGE: &str = "Usage: LS_RESECT <point>,<direction>[,<distance>] ... [anim]  (shots to \
                            Land Survey points in the drawing, direction in decimal degrees, e.g. \
                            LS_RESECT 101,45.5,120.3 102,130.25,98.1) | LS_RESECT <shots.csv> [anim]  \
                            (lines: knownN, knownE, direction_deg, distance, name). No distance = \
                            angle-only; 'anim' exports an animated-SVG explainer";

/// `LS_RESECT <shots> [anim]` — free-station resection. Solves the occupied
/// (unknown) point from shots to known control: combined (direction + distance,
/// least-squares similarity) when ≥2 shots carry distances, else angle-only
/// three-point (Tienstra). Draws the station, a ray to each known point, and a
/// label. The shots are typed as `<point>,<direction>[,<distance>]` to Land
/// Survey points in the drawing (#89), or read from a CSV of
/// `knownN, knownE, direction_deg[, distance][, name]` lines.
fn resect(host: &mut dyn HostApi, cmd: &str) {
    let rest = first_arg(cmd);
    if rest.is_empty() {
        host.push_info(RESECT_USAGE);
        return;
    }
    // A trailing `anim` keyword exports the explainer (path may contain spaces).
    let (arg, want_anim) = if rest.to_ascii_lowercase().ends_with(" anim") {
        (rest[..rest.len() - 5].trim(), true)
    } else {
        (rest, false)
    };
    let typed = !std::path::Path::new(arg).exists() && arg.split_whitespace().all(|t| t.contains(','));
    let (shots, source) = if typed {
        match typed_resection_shots(&survey_points(host), arg) {
            Ok(shots) => (shots, "the typed shots".to_string()),
            Err(e) => {
                host.push_error(&format!("LS_RESECT: {e}. {RESECT_USAGE}"));
                return;
            }
        }
    } else {
        let text = match read_text(arg) {
            Ok(t) => t,
            Err(e) => {
                host.push_error(&format!("LS_RESECT: cannot read \"{arg}\": {e}. {RESECT_USAGE}"));
                return;
            }
        };
        (resection::parse_resection_shots(&text), format!("\"{arg}\""))
    };
    if shots.len() < 2 {
        host.push_error(&format!(
            "LS_RESECT: {source} {} {} usable shot(s); need at least 2.",
            if typed { "give" } else { "has" },
            shots.len()
        ));
        return;
    }
    if let Err(e) = resect_solve(host, &shots, want_anim) {
        host.push_error(&format!("LS_RESECT: {e}"));
    }
}

/// What [`resect_solve`] found.
#[derive(Debug)]
pub(crate) struct ResectOutcome {
    /// `(E, N)` of the occupied station.
    pub station: (f64, f64),
    /// `combined` or `three_point`.
    pub method: &'static str,
    /// Grid azimuth = reading + orientation.
    pub orientation_deg: f64,
    pub scale: Option<f64>,
    pub rms: Option<f64>,
    /// Per-shot residuals (combined only), by point name.
    pub residuals: Vec<(String, f64)>,
    pub amplification: Option<f64>,
    pub warning: Option<String>,
    pub drawn_rays: usize,
}

/// Solve the station from `shots`, report it, and draw it: combined
/// (direction + distance) with ≥2 distances, else angle-only three-point.
pub(crate) fn resect_solve(
    host: &mut dyn HostApi,
    shots: &[resection::ResectionShot],
    want_anim: bool,
) -> Result<ResectOutcome, String> {
    if shots.len() < 2 {
        return Err(format!("{} usable shot(s); need at least 2.", shots.len()));
    }
    let with_dist = shots.iter().filter(|s| s.distance.is_some()).count();

    // Solve: combined (≥2 distances) else angle-only three-point (exactly 3).
    let (station, caption, mut outcome): ((f64, f64), String, ResectOutcome) = if with_dist >= 2 {
        let r = resection::resection_combined(shots).map_err(|e| e.to_string())?;
        host.push_output("LS_RESECT — combined (direction + distance, least-squares):");
        host.push_output(&format!("  station (E,N) : {:.4}, {:.4}", r.station.0, r.station.1));
        host.push_output(&format!(
            "  orientation   : {:.4}\u{b0}  (grid azimuth = reading + orientation)",
            r.orientation_deg
        ));
        host.push_output(&format!(
            "  scale check   : {:.8}{}",
            r.scale,
            if r.scale_blunder(1e-3) {
                "  <-- WARNING: strays from 1.0 (distance/EDM blunder?)"
            } else {
                ""
            }
        ));
        host.push_output(&format!("  residuals RMS : {:.5} ({} shots)", r.rms, r.residuals.len()));
        for (name, res) in r.residuals.iter().take(12) {
            host.push_output(&format!("            {name:>6}: {res:.5}"));
        }
        let cap = format!(
            "combined resection \u{b7} orient {:.3}\u{b0} \u{b7} scale {:.5} \u{b7} RMS {:.4}",
            r.orientation_deg, r.scale, r.rms
        );
        let outcome = ResectOutcome {
            station: r.station,
            method: "combined",
            orientation_deg: r.orientation_deg,
            scale: Some(r.scale),
            rms: Some(r.rms),
            residuals: r.residuals.clone(),
            amplification: None,
            warning: r.scale_blunder(1e-3).then(|| "scale strays from 1.0 (distance/EDM blunder?)".to_string()),
            drawn_rays: 0,
        };
        (r.station, cap, outcome)
    } else if shots.len() == 3 && with_dist == 0 {
        let r = resection::resection_three_point_shots(shots).map_err(|e| e.to_string())?;
        host.push_output("LS_RESECT — angle-only three-point (Tienstra):");
        host.push_output(&format!("  station (E,N) : {:.4}, {:.4}", r.station.0, r.station.1));
        host.push_output(&format!(
            "  orientation   : {:.4}\u{b0}  (grid azimuth = reading + orientation)",
            r.orientation_deg
        ));
        host.push_output(&format!(
            "  subtended     : BPC {:.4}\u{b0}, CPA {:.4}\u{b0}, APB {:.4}\u{b0}",
            r.subtended_deg[0], r.subtended_deg[1], r.subtended_deg[2]
        ));
        host.push_output(&format!(
            "  amplification : {:.1}x{}",
            r.amplification,
            if r.amplification > resection::DANGER_CIRCLE_WARN_AMPLIFICATION {
                "  <-- WARNING: near danger circle"
            } else {
                ""
            }
        ));
        let cap = format!(
            "angle-only three-point \u{b7} orient {:.3}\u{b0} \u{b7} amplification {:.1}x",
            r.orientation_deg, r.amplification
        );
        let outcome = ResectOutcome {
            station: r.station,
            method: "three_point",
            orientation_deg: r.orientation_deg,
            scale: None,
            rms: None,
            residuals: Vec::new(),
            amplification: Some(r.amplification),
            warning: (r.amplification > resection::DANGER_CIRCLE_WARN_AMPLIFICATION)
                .then(|| "near the danger circle".to_string()),
            drawn_rays: 0,
        };
        (r.station, cap, outcome)
    } else {
        return Err(format!(
            "need >=2 distance shots (combined) or exactly 3 angle shots \
             (three-point); got {} shots, {with_dist} with distances.",
            shots.len()
        ));
    };
    // Survey points need a visible point style.
    {
        let header = &mut host.document_mut().header;
        if header.point_display_mode == 0 {
            header.point_display_mode = 3;
        }
        if header.point_display_size == 0.0 {
            header.point_display_size = 5.0;
        }
    }

    host.push_undo("LS_RESECT draw");
    add_on_layer(
        host,
        EntityType::Point(CadPoint::at(Vector3::new(station.0, station.1, 0.0))),
        "LS-RESECT-STATION",
    );
    let mut spread = 0.0_f64;
    for s in shots {
        add_on_layer(
            host,
            EntityType::Point(CadPoint::at(Vector3::new(s.known.0, s.known.1, 0.0))),
            "LS-RESECT-KNOWN",
        );
        add_on_layer(
            host,
            EntityType::Line(Line::from_points(
                Vector3::new(station.0, station.1, 0.0),
                Vector3::new(s.known.0, s.known.1, 0.0),
            )),
            "LS-RESECT-RAYS",
        );
        spread = spread.max((s.known.0 - station.0).hypot(s.known.1 - station.1));
    }
    let h = (spread / 30.0).max(1.0);
    add_on_layer(
        host,
        EntityType::Text(
            Text::with_value(
                format!("STA E{:.3} N{:.3}", station.0, station.1),
                Vector3::new(station.0 + h, station.1 + h, 0.0),
            )
            .with_height(h),
        ),
        "LS-RESECT-LABEL",
    );
    host.bump_geometry();
    host.set_dirty();
    host.push_output(&format!(
        "LS_RESECT: drew station + {} ray(s) (layers LS-RESECT-STATION/KNOWN/RAYS/LABEL).",
        shots.len()
    ));

    // Optional animated-SVG explainer (known control fixed, station converges).
    if want_anim {
        let knowns: Vec<(f64, f64)> = shots.iter().map(|s| s.known).collect();
        let names: Vec<&str> = shots.iter().map(|s| s.name.as_str()).collect();
        let svg = viz::resection_anim_svg(&knowns, &names, station, &caption);
        write_anim_file(host, "resection", &svg);
    }
    outcome.drawn_rays = shots.len();
    Ok(outcome)
}

/// Shots typed as `<point>,<direction>[,<distance>]`, one per whitespace-
/// separated token, to Land Survey points in the drawing. Directions are
/// decimal degrees; a missing or empty distance makes the shot angle-only.
fn typed_resection_shots(
    points: &[(codec::Handle, pnezd::PnezdPoint)],
    arg: &str,
) -> Result<Vec<resection::ResectionShot>, String> {
    let mut shots = Vec::new();
    for tok in arg.split_whitespace() {
        let fields: Vec<&str> = tok.split(',').map(str::trim).collect();
        if !(2..=3).contains(&fields.len()) {
            return Err(format!("\"{tok}\" is not <point>,<direction>[,<distance>]"));
        }
        let p = point_by_number(points, fields[0])
            .ok_or_else(|| format!("no Land Survey point numbered \"{}\" in the drawing", fields[0]))?;
        let direction_deg = fields[1]
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("direction \"{}\" in \"{tok}\" is not a number", fields[1]))?;
        let distance = match fields.get(2).filter(|d| !d.is_empty()) {
            None => None,
            Some(d) => Some(
                d.parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .ok_or_else(|| format!("distance \"{d}\" in \"{tok}\" is not a positive number"))?,
            ),
        };
        shots.push(resection::ResectionShot {
            known: (p.easting, p.northing),
            direction_deg,
            distance,
            name: p.number.clone(),
        });
    }
    Ok(shots)
}

/// Draw the Helmert application as discrete stages so the transform can be seen:
/// each control point as source -> scaled -> rotated -> final (with its path),
/// the actual targets, residual vectors, and the two centroids. Returns the
/// entity count.
fn draw_helmert_stages(
    host: &mut dyn HostApi,
    steps: &transform::HelmertSteps,
    pairs: &[((f64, f64), (f64, f64))],
    max_resid: f64,
) -> usize {
    // Survey points need a visible point style.
    {
        let header = &mut host.document_mut().header;
        if header.point_display_mode == 0 {
            header.point_display_mode = 3;
        }
        if header.point_display_size == 0.0 {
            header.point_display_size = 5.0;
        }
    }
    let stage_layers = ["LS-HMT-0-SRC", "LS-HMT-1-SCALED", "LS-HMT-2-ROTATED", "LS-HMT-3-FINAL"];
    let mut n = 0usize;
    for &((se, sn), (de, dn)) in pairs {
        let st = steps.stages(se, sn);
        for (i, &(x, y)) in st.iter().enumerate() {
            add_on_layer(host, EntityType::Point(CadPoint::at(Vector3::new(x, y, 0.0))), stage_layers[i]);
            n += 1;
        }
        add_on_layer(host, EntityType::Point(CadPoint::at(Vector3::new(de, dn, 0.0))), "LS-HMT-TARGET");
        for w in 0..3 {
            let a = Vector3::new(st[w].0, st[w].1, 0.0);
            let b = Vector3::new(st[w + 1].0, st[w + 1].1, 0.0);
            add_on_layer(host, EntityType::Line(Line::from_points(a, b)), "LS-HMT-PATH");
        }
        let fin = Vector3::new(st[3].0, st[3].1, 0.0);
        let tgt = Vector3::new(de, dn, 0.0);
        add_on_layer(host, EntityType::Line(Line::from_points(fin, tgt)), "LS-HMT-RESID");
        n += 4;
    }
    for &(cx, cy) in &[steps.src_centroid, steps.dst_centroid] {
        add_on_layer(host, EntityType::Point(CadPoint::at(Vector3::new(cx, cy, 0.0))), "LS-HMT-CENTROID");
        n += 1;
    }

    // Numbered step annotations: 1-3 in place at the source centroid, 4 along
    // the move, 5 at the target. Height sized from the source control spread.
    let (smnx, smxx, smny, smxy) = pairs.iter().fold(
        (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY),
        |(a, b, c, e), &((se, sn), _)| (a.min(se), b.max(se), c.min(sn), e.max(sn)),
    );
    let h = ((smxx - smnx).max(smxy - smny) / 12.0).max(0.5);
    let (sg, dg) = (steps.src_centroid, steps.dst_centroid);
    let labels: [(f64, f64, String); 5] = [
        (sg.0 + h, sg.1 + h * 3.0, "1 source".to_string()),
        (sg.0 + h, sg.1 + h * 1.6, format!("2 scale x{:.5}", steps.scale())),
        (sg.0 + h, sg.1 + h * 0.2, format!("3 rotate {:.4} deg", steps.rotation_deg())),
        (
            (sg.0 + dg.0) / 2.0,
            (sg.1 + dg.1) / 2.0 + h * 1.5,
            format!("4 translate dE {:.2} dN {:.2}", dg.0 - sg.0, dg.1 - sg.1),
        ),
        (dg.0 + h, dg.1 + h * 3.0, format!("5 residual max {:.4}", max_resid)),
    ];
    for (x, y, text) in labels {
        add_on_layer(
            host,
            EntityType::Text(Text::with_value(text, Vector3::new(x, y, 0.0)).with_height(h)),
            "LS-HMT-LABEL",
        );
        n += 1;
    }
    n
}

/// Set an entity's layer and add it (no XDATA), for transient/illustrative geometry.
fn add_on_layer(host: &mut dyn HostApi, mut ent: EntityType, layer: &str) {
    ent.common_mut().layer = layer.to_string();
    host.add_entity(ent);
}

/// `LS_LIST` — list each Land Survey point (number, E/N/Z, description) read
/// back from the `LANDSURVEY_POINT` XDATA record and the point geometry.
fn list_points(host: &mut dyn HostApi) {
    // Collect first (immutable borrow of the document), then emit (needs &mut).
    let mut rows: Vec<String> = Vec::new();
    for e in host.document().entities() {
        let Some(rec) = e.common().extended_data.get_record(XDATA_POINT) else {
            continue;
        };
        // The record holds [number, description] as strings (see import_pnezd).
        let mut strs = rec.values.iter().filter_map(|v| match v {
            XDataValue::String(s) => Some(s.as_str()),
            _ => None,
        });
        let number = strs.next().unwrap_or("");
        let description = strs.next().unwrap_or("");
        let (east, north, elev) = match e {
            EntityType::Point(p) => (p.location.x, p.location.y, p.location.z),
            _ => (0.0, 0.0, 0.0),
        };
        rows.push(format!(
            "  {number:<8} E {east:.3}  N {north:.3}  Z {elev:.3}  {description}"
        ));
    }

    if rows.is_empty() {
        host.push_output("LS_LIST: no Land Survey points in drawing.");
        return;
    }
    host.push_output(&format!("LS_LIST: {} Land Survey point(s):", rows.len()));
    for r in &rows {
        host.push_output(r);
    }
}

/// `LS_PNEZDOUT <file> [pnezd|penzd] [selected] [range=<spec>] [tab] [dp=<n>]`
/// — write the drawing's Land Survey points to a point file for the data
/// collector (issue #60), in point-number order. `selected` writes the
/// selected points (a selected label stands for its point); `range=1-50,100,CP1`
/// filters by number; `tab` separates fields with tabs instead of commas;
/// `dp=` sets the decimal places (default 4). An existing file is replaced.
fn export_pnezd(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_PNEZDOUT <file> [pnezd|penzd] [selected] [range=1-50,100] [tab] [dp=<n>]";
    let rest = first_arg(cmd);
    if rest.is_empty() {
        host.push_info(USAGE);
        return;
    }

    // Peel trailing options off in any order; the remainder is the path, which
    // may contain spaces.
    let mut path = rest;
    let mut order = pnezd::Order::Pnezd;
    let mut selected = false;
    let mut delimiter = ',';
    let mut decimals = 4usize;
    let mut filter: Option<pnezd::NumberFilter> = None;
    loop {
        let trimmed = path.trim_end();
        let Some(idx) = trimmed.rfind(char::is_whitespace) else {
            break;
        };
        let word = trimmed[idx + 1..].to_ascii_lowercase();
        match word.as_str() {
            "pnezd" => order = pnezd::Order::Pnezd,
            "penzd" => order = pnezd::Order::Penzd,
            "selected" => selected = true,
            "tab" => delimiter = '\t',
            "comma" => delimiter = ',',
            w if w.starts_with("range=") => match pnezd::NumberFilter::parse(&trimmed[idx + 1 + 6..]) {
                Some(f) => filter = Some(f),
                None => {
                    host.push_error(&format!("LS_PNEZDOUT: cannot read \"{}\" as a point range. {USAGE}", &trimmed[idx + 1..]));
                    return;
                }
            },
            w if w.starts_with("dp=") => match w[3..].parse::<usize>() {
                Ok(n) if n <= 8 => decimals = n,
                _ => {
                    host.push_error(&format!("LS_PNEZDOUT: dp must be 0 to 8. {USAGE}"));
                    return;
                }
            },
            _ => break,
        }
        path = &trimmed[..idx];
    }
    let path = path.trim().trim_matches('"');
    if path.is_empty() {
        host.push_info(USAGE);
        return;
    }

    let mut points: Vec<pnezd::PnezdPoint> = if selected {
        let sel = selected_points(host);
        if sel.is_empty() {
            host.push_error("LS_PNEZDOUT: no Land Survey points (or their labels) are selected.");
            return;
        }
        sel
    } else {
        survey_points(host).into_iter().map(|(_, p)| p).collect()
    };
    if let Some(f) = &filter {
        points.retain(|p| f.matches(&p.number));
    }
    if points.is_empty() {
        host.push_error(&format!(
            "LS_PNEZDOUT: no Land Survey points {}to write.",
            if filter.is_some() { "in that range " } else { "in the drawing " }
        ));
        return;
    }
    points.sort_by_key(|p| pnezd::number_sort_key(&p.number));

    let text = pnezd::write(&points, order, delimiter, decimals);
    if let Err(e) = fs::write(path, text) {
        host.push_error(&format!("LS_PNEZDOUT: cannot write \"{path}\": {e}"));
        return;
    }
    host.push_output(&format!(
        "LS_PNEZDOUT: wrote {} point(s) to \"{path}\" ({}, {}-delimited, {decimals} decimal places).",
        points.len(),
        match order {
            pnezd::Order::Pnezd => "PNEZD",
            pnezd::Order::Penzd => "PENZD",
        },
        if delimiter == '\t' { "tab" } else { "comma" },
    ));
}

/// `LS_POINT <N> <E> [Z] [description] [number=<n>] [overwrite]` — create a
/// Land Survey point from typed coordinates (issue #61), e.g. a search point
/// to send to the data collector with `LS_PNEZDOUT`. It is tagged, layered by
/// code and labelled exactly like an imported point. The number defaults to
/// the next free one; an existing number is refused unless `overwrite`, which
/// replaces that point and its labels. A description that begins with a
/// number needs the elevation typed before it.
fn create_point(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_POINT <N> <E> [Z] [description] [number=<n>] [overwrite]";
    let mut number: Option<String> = None;
    let mut overwrite = false;
    let mut words: Vec<&str> = Vec::new();
    for t in cmd.split_whitespace().skip(1) {
        let lower = t.to_ascii_lowercase();
        if let Some(n) = lower.strip_prefix("number=") {
            if n.is_empty() {
                host.push_error(&format!("LS_POINT: number= needs a point number. {USAGE}"));
                return;
            }
            number = Some(t[7..].to_string());
        } else if lower == "overwrite" {
            overwrite = true;
        } else {
            words.push(t);
        }
    }
    let coords: Vec<f64> = words
        .iter()
        .take(3)
        .map_while(|t| t.parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect();
    if coords.len() < 2 {
        host.push_info(USAGE);
        return;
    }
    let description = words[coords.len()..].join(" ");

    let points = survey_points(host);
    let number = number.unwrap_or_else(|| {
        let max = points.iter().filter_map(|(_, p)| p.number.trim().parse::<u64>().ok()).max();
        (max.unwrap_or(0) + 1).to_string()
    });
    let existing: Vec<codec::Handle> = points.iter().filter(|(_, p)| p.number == number).map(|(h, _)| *h).collect();
    if !existing.is_empty() && !overwrite {
        host.push_error(&format!(
            "LS_POINT: point {number} already exists; add 'overwrite' to replace it, or give another number=."
        ));
        return;
    }

    let point = pnezd::PnezdPoint {
        number: number.clone(),
        northing: coords[0],
        easting: coords[1],
        elevation: coords.get(2).copied().unwrap_or(0.0),
        description,
    };
    // Size the labels like the ones already drawn, so a new point matches.
    let height = existing_label_height(host).unwrap_or_else(|| {
        let mut all: Vec<pnezd::PnezdPoint> = points.iter().map(|(_, p)| p.clone()).collect();
        all.push(point.clone());
        label_height(&all)
    });

    host.push_undo("LS_POINT");
    let replaced = if existing.is_empty() {
        0
    } else {
        let labels: Vec<codec::Handle> = label_numbers(host)
            .into_iter()
            .filter(|(_, n)| *n == number)
            .map(|(h, _)| h)
            .collect();
        existing.iter().chain(&labels).filter(|&&h| host.remove_entity(h)).count();
        existing.len()
    };
    draw_survey_points_sized(host, std::slice::from_ref(&point), false, height);
    host.bump_geometry();
    host.set_dirty();
    host.push_output(&format!(
        "LS_POINT: {} point {number}: N {:.3}  E {:.3}  Z {:.3}{}.",
        if replaced > 0 { "replaced" } else { "created" },
        point.northing,
        point.easting,
        point.elevation,
        if point.description.is_empty() { String::new() } else { format!("  {}", point.description) },
    ));
}

/// The text height of the point-number labels already in the drawing, if any.
fn existing_label_height(host: &dyn HostApi) -> Option<f64> {
    host.document().entities().find_map(|e| match e {
        EntityType::Text(t) => {
            let rec = e.common().extended_data.get_record(XDATA_LABEL)?;
            let field = rec.values.iter().filter_map(|v| match v {
                XDataValue::String(s) => Some(s.as_str()),
                _ => None,
            }).nth(3)?;
            (field == "number").then_some(t.height)
        }
        _ => None,
    })
}

/// `LS_FINISH [lines] [symbols] [mode=strings|xyz] [order=shot|number]
/// [scale=<n>] [preview]` — field-to-finish: connect the Land Survey points in
/// the drawing into figures from their coded descriptions, and place plan
/// symbols on them (see `landsurvey::finish`, `landsurvey::symbols` and
/// `docs/field-to-finish-design.md`). Points are taken in the order they were
/// imported. Figures are polylines tagged `LANDSURVEY_FIGURE`, symbols block
/// inserts tagged `LANDSURVEY_SYMBOL`; a re-run first removes what it drew
/// before, so edited codes never leave doubles. With neither `lines` nor
/// `symbols` it does both. `preview` reports without drawing.
fn finish(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_FINISH [lines] [symbols] [mode=strings|xyz] [order=shot|number] [scale=<n>] [preview]";
    let mut opts = landsurvey::finish::Options::default();
    let (mut lines, mut symbols, mut preview) = (false, false, false);
    let mut scale: Option<f64> = None;
    for arg in cmd.split_whitespace().skip(1) {
        let lower = arg.to_ascii_lowercase();
        match lower.as_str() {
            "lines" => lines = true,
            "symbols" => symbols = true,
            "preview" => preview = true,
            "mode=strings" => opts.mode = landsurvey::finish::Mode::Strings,
            "mode=xyz" => opts.mode = landsurvey::finish::Mode::Xyz,
            "order=shot" => opts.order = landsurvey::finish::Order::Shot,
            "order=number" => opts.order = landsurvey::finish::Order::Number,
            _ => match lower
                .strip_prefix("scale=")
                .map(|v| v.trim_start_matches("1:").parse::<f64>())
            {
                Some(Ok(n)) if n.is_finite() && n > 0.0 => scale = Some(n),
                _ => {
                    host.push_info(USAGE);
                    return;
                }
            },
        }
    }
    if !lines && !symbols {
        lines = true;
        symbols = true;
    }

    // Survey points in import order (handles are allocated increasing), and
    // the figures and symbols a previous run drew.
    let mut tagged: Vec<(codec::Handle, landsurvey::finish::CodedPoint)> = Vec::new();
    let mut old: Vec<codec::Handle> = Vec::new();
    let mut old_symbols: Vec<codec::Handle> = Vec::new();
    for e in host.document().entities() {
        let handle = e.common().handle;
        if e.common().extended_data.get_record(XDATA_FIGURE).is_some() {
            old.push(handle);
            continue;
        }
        if e.common().extended_data.get_record(XDATA_SYMBOL).is_some() {
            old_symbols.push(handle);
            continue;
        }
        let (EntityType::Point(p), Some((name, description))) = (e, named_tag(e, XDATA_POINT)) else {
            continue;
        };
        tagged.push((
            handle,
            landsurvey::finish::CodedPoint {
                name,
                northing: p.location.y,
                easting: p.location.x,
                elevation: p.location.z,
                description,
            },
        ));
    }
    if tagged.is_empty() {
        host.push_error("LS_FINISH: no Land Survey points in the drawing. Import some first (LS_PNEZD, LS_RAW, LS_LANDXML).");
        return;
    }
    tagged.sort_by_key(|(h, _)| *h);
    let points: Vec<_> = tagged.into_iter().map(|(_, p)| p).collect();

    let library = crate::state::state().code_library.clone();
    if !preview {
        host.push_undo("LS_FINISH");
    }
    if lines {
        finish_lines(host, &points, &opts, &library, &old, preview);
    }
    if symbols {
        finish_symbols(host, &points, &library, scale, &old_symbols, preview);
    }
}

/// The linework half of `LS_FINISH`.
fn finish_lines(
    host: &mut dyn HostApi,
    points: &[landsurvey::finish::CodedPoint],
    opts: &landsurvey::finish::Options,
    library: &Option<(String, landsurvey::library::Library)>,
    old: &[codec::Handle],
    preview: bool,
) {
    let lib = library.as_ref().map(|(_, l)| l);
    let lw = landsurvey::finish::build_with(points, opts, lib);
    let mode = match opts.mode {
        landsurvey::finish::Mode::Strings => "string-numbered codes",
        landsurvey::finish::Mode::Xyz => "XYZ prefix codes",
    };
    let order = match opts.order {
        landsurvey::finish::Order::Shot => "shot order",
        landsurvey::finish::Order::Number => "point-number order",
    };

    let replaced = if preview {
        0
    } else {
        let n = old.iter().filter(|&&h| host.remove_entity(h)).count();
        let mut batch = Batch::new();
        let mut missing_linetypes = std::collections::BTreeSet::new();
        // Layers this run created with the library's colour and linetype, and
        // the ones it asked for (the host refuses when it cannot).
        let mut styled_layers = std::collections::HashSet::new();
        let mut asked = std::collections::HashSet::new();
        for f in &lw.figures {
            let style = lib.zip(f.row).map(|(l, r)| &l.codes[r]);
            let layer = match style.map(|c| c.line_layer.trim()).filter(|l| !l.is_empty()) {
                Some(l) => layer_name_safe(l),
                None => format!("LS-LN-{}", layer_safe(&f.code)),
            };
            let mut ent = if style.is_some_and(|c| c.three_d) {
                let at = |v: &landsurvey::finish::Vertex| {
                    let p = &points[v.point];
                    Vector3::new(p.easting, p.northing, p.elevation)
                };
                let mut pl = Polyline3D::from_points(f.vertices.iter().map(at).collect());
                pl.flags.closed = f.closed;
                EntityType::Polyline3D(pl)
            } else {
                let verts: Vec<(f64, f64, f64)> = f
                    .vertices
                    .iter()
                    .map(|v| (points[v.point].easting, points[v.point].northing, 0.0))
                    .collect();
                let mut lw = lwpolyline(&verts, f.closed);
                lw.constant_width = style.map_or(0.0, |c| c.width);
                EntityType::LwPolyline(lw)
            };
            if let Some(c) = style {
                let lt = c.line_type.trim();
                let named = !lt.is_empty() && !["CONTINUOUS", "BYLAYER"].contains(&lt.to_ascii_uppercase().as_str());
                // A linetype the drawing has not loaded would not survive a
                // save; leave it by layer and say so.
                let linetype = (named && host.document().line_types.contains(lt)).then(|| lt.to_string());
                if named && linetype.is_none() {
                    missing_linetypes.insert(lt.to_ascii_uppercase());
                }
                // As AutoMAP does, a new layer takes the row's colour and
                // linetype, so the figure stays by layer. Where the layer
                // already exists, or the host cannot create it, the figure
                // carries them itself.
                if (c.color.is_some() || linetype.is_some())
                    && !host.document().layers.contains(&layer)
                    && asked.insert(layer.clone())
                    && host
                        .add_layer(LayerConfig {
                            name: layer.clone(),
                            color: c.color.map(Color::from_index),
                            linetype: linetype.clone(),
                            ..Default::default()
                        })
                        .is_some()
                {
                    styled_layers.insert(layer.clone());
                }
                if !styled_layers.contains(&layer) {
                    if let Some(aci) = c.color {
                        ent.common_mut().color = Color::from_index(aci);
                    }
                    if let Some(lt) = linetype {
                        ent.common_mut().linetype = lt;
                    }
                }
            }
            let first = &points[f.vertices[0].point].name;
            let last = &points[f.vertices[f.vertices.len() - 1].point].name;
            let mut rec = ExtendedDataRecord::new(XDATA_FIGURE);
            for v in [&f.string, &f.code, first, last, &f.vertices.len().to_string()] {
                rec.add_value(XDataValue::String(v.clone()));
            }
            batch.add_tagged(ent, &layer, rec);
        }
        batch.commit(host);
        if !missing_linetypes.is_empty() {
            host.push_info(&format!(
                "LS_FINISH: linetype(s) {} are not loaded in this drawing; those figures use their layer's linetype.",
                missing_linetypes.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        if !styled_layers.is_empty() {
            let mut names: Vec<_> = styled_layers.into_iter().collect();
            names.sort();
            host.push_output(&format!(
                "LS_FINISH: created layer(s) {} with the library's colour and linetype.",
                names.join(", ")
            ));
        }
        host.bump_geometry();
        host.set_dirty();
        n
    };

    host.push_output(&format!(
        "LS_FINISH{}: {} figure(s) from {} point(s), {mode}, {order}, {}.{}",
        if preview { " preview" } else { "" },
        lw.figures.len(),
        points.len(),
        match library {
            Some((name, _)) => format!("library {name}"),
            None => "no library".to_string(),
        },
        if replaced > 0 { format!(" Replaced {replaced} figure(s) from the last run.") } else { String::new() }
    ));
    for f in &lw.figures {
        let first = &points[f.vertices[0].point].name;
        let last = &points[f.vertices[f.vertices.len() - 1].point].name;
        host.push_output(&format!(
            "  {:<10} {} point(s), {first} to {last}{}",
            f.string,
            f.vertices.len(),
            if f.closed { ", closed" } else { "" }
        ));
    }
    let curves = lw.curve_vertices();
    if curves > 0 {
        host.push_info(&format!(
            "LS_FINISH: {curves} curve point(s) are drawn as straight segments for now."
        ));
    }
    for w in &lw.warnings {
        host.push_info(&format!("LS_FINISH: {w}"));
    }
}

/// The symbols half of `LS_FINISH`: a built-in plan symbol on every point
/// whose code has one — the library row's `SYMBOL` when a library is loaded,
/// otherwise the built-in code list (`OIP` found iron post, `IP` placed, …).
/// Each symbol is defined once as a block `LS-SYM-<NAME>` (drawn in plotted
/// mm) and inserted at the plot scale; when the host cannot define blocks the
/// symbols are drawn as plain geometry instead. Either way every piece is
/// tagged `LANDSURVEY_SYMBOL` so a re-run replaces it.
fn finish_symbols(
    host: &mut dyn HostApi,
    points: &[landsurvey::finish::CodedPoint],
    library: &Option<(String, landsurvey::library::Library)>,
    scale: Option<f64>,
    old: &[codec::Handle],
    preview: bool,
) {
    use landsurvey::symbols;
    let (plot, feet) = {
        let st = crate::state::state();
        (scale.or(st.label_scale), st.label_imperial)
    };
    let defaulted = plot.is_none();
    let plot = plot.unwrap_or(DEFAULT_PLOT_SCALE);
    let per_mm = symbols::units_per_mm(plot, feet);

    // (point, code, symbol, insert scale, layer)
    let mut placed: Vec<(usize, String, symbols::Symbol, f64, String)> = Vec::new();
    let mut unavailable = std::collections::BTreeSet::new();
    for (i, p) in points.iter().enumerate() {
        let code = p.description.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        let hit = match library {
            Some((_, lib)) => lib.lookup(&p.description).and_then(|r| {
                let c = &lib.codes[r];
                if c.symbol.trim().is_empty() {
                    return None;
                }
                match symbols::for_symbol_file(&c.symbol) {
                    Some(s) => {
                        let layer = c.symbol_layer.trim();
                        let layer = if layer.is_empty() { "LS-SYM".to_string() } else { layer_name_safe(layer) };
                        Some((s, c.symbol_scale, layer))
                    }
                    None => {
                        unavailable.insert(c.symbol.trim().to_string());
                        None
                    }
                }
            }),
            None => symbols::default_for_code(&code).map(|s| (s, 1.0, "LS-SYM".to_string())),
        };
        if let Some((s, k, layer)) = hit {
            placed.push((i, code, s, per_mm * k, layer));
        }
    }

    let mut how = "";
    let mut replaced = 0;
    if !preview {
        replaced = old.iter().filter(|&&h| host.remove_entity(h)).count();
        // Define each symbol used once, as a block in plotted mm.
        let mut names: Vec<&symbols::Symbol> = Vec::new();
        for (_, _, s, _, _) in &placed {
            if !names.iter().any(|n| n.name == s.name) {
                names.push(s);
            }
        }
        let mut blocks = true;
        for s in &names {
            let block = format!("LS-SYM-{}", s.name);
            if host.document().block_records.get(&block).is_some() {
                continue;
            }
            let parts: Vec<codec::Handle> = symbol_entities(s, [0.0, 0.0], 1.0)
                .into_iter()
                .map(|mut e| {
                    e.common_mut().layer = "0".to_string();
                    host.add_entity(e)
                })
                .collect();
            let made = host.table_operation(TableOperation::BlockCreate {
                name: block.clone(),
                entities: parts.clone(),
                base_point: [0.0, 0.0, 0.0],
                erase_originals: true,
                description: Some(format!("{} ({}), B.C. Reg. 229/2001 s. 29", s.title, if s.found { "found" } else { "placed" })),
            });
            if let Err(e) = made {
                for h in parts {
                    host.remove_entity(h);
                }
                // The drawing this plugin sees can trail the host's; a block
                // the host already has is just as good.
                if e.contains("already exists") {
                    continue;
                }
                host.push_info(&format!("LS_FINISH: the host could not define symbol blocks ({e}); drawing symbols as plain geometry."));
                blocks = false;
                break;
            }
        }
        let mut batch = Batch::new();
        for (i, code, s, k, layer) in &placed {
            let p = &points[*i];
            let mut rec = ExtendedDataRecord::new(XDATA_SYMBOL);
            for v in [&p.name, code, &s.name.to_string()] {
                rec.add_value(XDataValue::String(v.clone()));
            }
            if blocks {
                let ins = Insert::new(format!("LS-SYM-{}", s.name), Vector3::new(p.easting, p.northing, 0.0))
                    .with_scale(*k, *k, *k);
                batch.add_tagged(EntityType::Insert(ins), layer, rec);
            } else {
                for e in symbol_entities(s, [p.easting, p.northing], *k) {
                    batch.add_tagged(e, layer, rec.clone());
                }
            }
        }
        batch.commit(host);
        host.bump_geometry();
        host.set_dirty();
        how = if blocks { " as blocks" } else { " as plain geometry" };
    }

    let mut counts: Vec<(&'static str, &'static str, bool, usize)> = Vec::new();
    for (_, _, s, _, _) in &placed {
        match counts.iter_mut().find(|c| c.0 == s.name) {
            Some(c) => c.3 += 1,
            None => counts.push((s.name, s.title, s.found, 1)),
        }
    }
    if placed.is_empty() {
        host.push_output(&format!(
            "LS_FINISH{}: no symbols; no point's code has one.{}",
            if preview { " preview" } else { "" },
            if replaced > 0 { format!(" Removed {replaced} symbol entit(ies) from the last run.") } else { String::new() }
        ));
        return;
    }
    host.push_output(&format!(
        "LS_FINISH{}: {} symbol(s){how} at 1:{plot}{}.{}",
        if preview { " preview" } else { "" },
        placed.len(),
        if defaulted { " (no plot scale set; use scale=<n> or LS_LABELSTYLE SCALE)" } else { "" },
        if replaced > 0 { format!(" Replaced {replaced} symbol entit(ies) from the last run.") } else { String::new() }
    ));
    for (name, title, found, n) in counts {
        host.push_output(&format!("  {name:<6} {n:>4}  {} {title}", if found { "found" } else { "placed" }));
    }
    if !unavailable.is_empty() {
        host.push_info(&format!(
            "LS_FINISH: no built-in symbol for {}; only the BC standard monument symbols are built in, and symbol drawings are not read yet.",
            unavailable.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
}

/// A symbol's primitives as entities, scaled by `k` and placed at `at`.
/// Discs are zero-length donuts (a closed two-vertex polyline whose width is
/// its radius); filled polygons are SOLIDs, fanned into triangles and quads.
fn symbol_entities(s: &landsurvey::symbols::Symbol, at: [f64; 2], k: f64) -> Vec<EntityType> {
    use landsurvey::symbols::Prim;
    let v = |q: [f64; 2]| Vector3::new(q[0], q[1], 0.0);
    let mut out = Vec::new();
    for prim in &s.prims {
        match prim.place(at, k) {
            Prim::Circle { c, r } => out.push(EntityType::Circle(Circle::from_center_radius(v(c), r))),
            Prim::Disc { c, r } => {
                let mut lw = lwpolyline(&[(c[0] - r / 2.0, c[1], 1.0), (c[0] + r / 2.0, c[1], 1.0)], true);
                lw.constant_width = r;
                out.push(EntityType::LwPolyline(lw));
            }
            Prim::Poly { pts, closed } => {
                let verts: Vec<(f64, f64, f64)> = pts.iter().map(|q| (q[0], q[1], 0.0)).collect();
                out.push(EntityType::LwPolyline(lwpolyline(&verts, closed)));
            }
            Prim::Fill { pts } => {
                // SOLID corners run 1-2 / 3-4 across, so a quad a-b-c-d is
                // given as a, b, d, c.
                let mut i = 1;
                while i + 1 < pts.len() {
                    let (a, b, c) = (pts[0], pts[i], pts[i + 1]);
                    if i + 2 < pts.len() {
                        let d = pts[i + 2];
                        out.push(EntityType::Solid(Solid::new(v(a), v(b), v(d), v(c))));
                        i += 2;
                    } else {
                        out.push(EntityType::Solid(Solid::new(v(a), v(b), v(c), v(c))));
                        i += 1;
                    }
                }
            }
        }
    }
    out
}

/// `LS_LIBRARY [LOAD <library.csv> | RESET | SHOW]` — the field-to-finish
/// code library, in MicroSurvey's AutoMAP CSV format: which codes connect
/// into linework and their layer, linetype, colour, 2D/3D and width. Kept for
/// the session; `LS_FINISH` uses it. With no argument, or `SHOW`, lists it.
fn library_cmd(host: &mut dyn HostApi, cmd: &str) {
    const USAGE: &str = "Usage: LS_LIBRARY [LOAD <library.csv> | RESET | SHOW]";
    let rest = first_arg(cmd);
    let (word, arg) = match rest.split_once(char::is_whitespace) {
        Some((w, a)) => (w.to_ascii_uppercase(), a.trim()),
        None => (rest.to_ascii_uppercase(), ""),
    };
    match word.as_str() {
        "LOAD" if !arg.is_empty() => {
            let text = match read_text(arg) {
                Ok(t) => t,
                Err(e) => {
                    host.push_error(&format!("LS_LIBRARY: cannot read \"{arg}\": {e}"));
                    return;
                }
            };
            match landsurvey::library::Library::parse(&text) {
                Ok(lib) => {
                    let name = std::path::Path::new(arg)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| arg.to_string());
                    let connect = lib.codes.iter().filter(|c| c.connect).count();
                    let symbols = lib.codes.iter().filter(|c| !c.symbol.is_empty()).count();
                    host.push_output(&format!(
                        "LS_LIBRARY: loaded {name}: {} code(s), {connect} connect into linework, {symbols} with a symbol.",
                        lib.codes.len()
                    ));
                    crate::state::state().code_library = Some((name, lib));
                }
                Err(e) => host.push_error(&format!("LS_LIBRARY: \"{arg}\" is not a usable AutoMAP library: {e}")),
            }
        }
        "RESET" => {
            crate::state::state().code_library = None;
            host.push_output("LS_LIBRARY: cleared; LS_FINISH connects string-numbered codes.");
        }
        "" | "SHOW" => {
            let library = crate::state::state().code_library.clone();
            let Some((name, lib)) = library else {
                host.push_output(
                    "LS_LIBRARY: no library loaded; LS_FINISH connects string-numbered codes \
                     (ER1, BLDG2) on LS-LN-<CODE> layers. Load one with LS_LIBRARY LOAD <file.csv>.",
                );
                return;
            };
            host.push_output(&format!("LS_LIBRARY: {name}, {} code(s):", lib.codes.len()));
            for c in &lib.codes {
                let mut line = format!("  {:<12}", c.key);
                if c.connect {
                    line.push_str(&format!(
                        " lines on {}{}{}{}",
                        if c.line_layer.is_empty() { "LS-LN-<CODE>" } else { &c.line_layer },
                        if c.line_type.is_empty() { String::new() } else { format!(", {}", c.line_type) },
                        c.color.map(|i| format!(", colour {i}")).unwrap_or_default(),
                        if c.three_d { ", 3D" } else { "" },
                    ));
                }
                if !c.symbol.is_empty() {
                    line.push_str(&format!(" symbol {}", c.symbol));
                }
                if !c.connect && c.symbol.is_empty() {
                    line.push_str(" point only");
                }
                host.push_output(&line);
            }
        }
        _ => host.push_info(USAGE),
    }
}

/// `name` with the characters DWG forbids in layer names replaced by `_`
/// (spaces are allowed, as in AutoMAP layers such as `CURB TOP`).
fn layer_name_safe(name: &str) -> String {
    name.chars()
        .map(|c| if "<>/\\\":;?*|=`".contains(c) { '_' } else { c })
        .collect()
}

/// `LS_IMPORTPLAN <path.json>` — import recognized plan geometry (the
/// `plan2cad` / `plat2json` pipelines' JSON) faithfully: each element becomes
/// an entity on its named layer, tagged with `LANDSURVEY_PLAN` XDATA (source
/// filename). Ordered chains (`polylines` / `plines`) import as LWPolylines;
/// line segments that merely re-state a chain's edges are skipped.
fn import_plan(host: &mut dyn HostApi, cmd: &str) {
    let arg = first_arg(cmd);
    if arg.is_empty() {
        host.push_info("Usage: LS_IMPORTPLAN <path-to-plan.json>");
        return;
    }
    let text = match fs::read_to_string(arg) {
        Ok(t) => t,
        Err(e) => {
            host.push_error(&format!("LS_IMPORTPLAN: cannot read \"{arg}\": {e}"));
            return;
        }
    };
    let plan = match plan::parse(&text) {
        Ok(p) => p,
        Err(e) => {
            host.push_error(&format!("LS_IMPORTPLAN: invalid plan JSON: {e}"));
            return;
        }
    };
    let source = std::path::Path::new(arg)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| arg.to_string());

    host.push_undo("LS_IMPORTPLAN");
    let mut n = 0usize;
    let mut layers = std::collections::BTreeSet::new();

    // Polylines first (plat2json chains — traced, and arc-fitted with bulge
    // vertices). Each chain becomes one LWPolyline; a chain whose last point
    // repeats the first imports closed. Their edges and arc segments are
    // remembered so the flattened `lines`/`arcs` duplicates the pipeline also
    // emits (for sinks without polyline support) aren't drawn twice.
    let mut chain_edges: std::collections::HashSet<plan::SegKey> =
        std::collections::HashSet::new();
    let mut chain_arcs: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
    for pl in &plan.polylines {
        chain_edges.extend(pl.edge_keys());
        chain_arcs.extend(pl.bulged_segments());
        let (pts, closed) = pl.ring();
        if pts.len() < 2 {
            continue;
        }
        let mut lw = LwPolyline::new();
        for (x, y, bulge) in pts {
            lw.add_point_with_bulge(Vector2::new(*x, *y), *bulge);
        }
        lw.is_closed = closed;
        place(host, EntityType::LwPolyline(lw), &pl.layer, &source);
        layers.insert(pl.layer.clone());
        n += 1;
    }

    let mut dup = 0usize;
    for (x1, y1, x2, y2, layer) in &plan.lines {
        if chain_edges.contains(&plan::seg_key(*x1, *y1, *x2, *y2)) {
            dup += 1;
            continue;
        }
        let ent = EntityType::Line(Line::from_points(
            Vector3::new(*x1, *y1, 0.0),
            Vector3::new(*x2, *y2, 0.0),
        ));
        place(host, ent, layer, &source);
        layers.insert(layer.clone());
        n += 1;
    }
    // Matching a flattened arc entry to a bulged chain segment: both come from
    // the same rounded values, so 1e-3 drawing units is ample.
    const ARC_DUP_TOL: f64 = 1e-3;
    for (cx, cy, r, start_deg, end_deg, layer) in &plan.arcs {
        if chain_arcs.iter().any(|&seg| {
            plan::arc_duplicates_segment(*cx, *cy, *r, *start_deg, *end_deg, seg, ARC_DUP_TOL)
        }) {
            dup += 1;
            continue;
        }
        // Source angles are degrees; acadrust arc angles are radians.
        let ent = EntityType::Arc(CadArc::from_center_radius_angles(
            Vector3::new(*cx, *cy, 0.0),
            *r,
            start_deg.to_radians(),
            end_deg.to_radians(),
        ));
        place(host, ent, layer, &source);
        layers.insert(layer.clone());
        n += 1;
    }
    for (cx, cy, r, layer) in &plan.circles {
        let ent = EntityType::Circle(Circle::from_center_radius(Vector3::new(*cx, *cy, 0.0), *r));
        place(host, ent, layer, &source);
        layers.insert(layer.clone());
        n += 1;
    }
    for (x, y, value, style) in &plan.texts {
        let ent = EntityType::Text(
            Text::with_value(plan::decode_text(value), Vector3::new(*x, *y, 0.0))
                .with_height(PLAN_TEXT_HEIGHT),
        );
        // For texts the 4th field is a style/annotation-layer name.
        place(host, ent, style, &source);
        layers.insert(style.clone());
        n += 1;
    }

    host.bump_geometry();
    host.set_dirty();
    let dup_note = if dup > 0 {
        format!(" ({dup} element(s) already covered by polylines skipped)")
    } else {
        String::new()
    };
    host.push_output(&format!(
        "LS_IMPORTPLAN: {n} entities on {} layer(s) from {source}.{dup_note}",
        layers.len()
    ));
}

/// Put `ent` on `layer`, add it, and tag it with `LANDSURVEY_PLAN` XDATA.
/// The layer is set before `add_entity` (which only assigns a handle/owner, so
/// it preserves the layer); the XDATA is written via `write_record` so the
/// APPID is registered for DWG/DXF round-trip.
fn place(host: &mut dyn HostApi, mut ent: EntityType, layer: &str, source: &str) {
    ent.common_mut().layer = layer.to_string();
    let handle = host.add_entity(ent);
    let mut rec = ExtendedDataRecord::new(XDATA_PLAN);
    rec.add_value(XDataValue::String(source.to_string()));
    host.write_record(handle, rec);
}

#[cfg(test)]
mod tests {
    use super::*;
    use codec::tables::{AppId, TableEntry};
    use codec::{Document, DwgReader, DwgWriter};
    use landsurvey::alignment;
    use std::io::Cursor;

    /// Minimal in-memory host: enough of `HostApi` for the dispatch paths the
    /// tests drive (document + add_entity + XDATA + command-line capture).
    /// Interactive/state/reader surfaces are unreachable from those paths and
    /// panic if hit.
    struct TestHost {
        doc: Document,
        log: Vec<String>,
        /// Calls to `add_entity` / `add_entities`, for the batching tests.
        single_adds: usize,
        bulk_adds: usize,
        /// Accept this many `add_entities` calls, then return no handles, as
        /// the host does when a message is over its IPC size limit.
        bulk_limit: Option<usize>,
        /// Accept only this many items on the next bulk call (simulated partial IPC write).
        bulk_partial_once: Option<usize>,
        blocked_remove: Option<codec::Handle>,
        blocked_add_layer: Option<String>,
        blocked_modify_layer: Option<String>,
        /// Answer `add_layer` and `table_operation(BlockCreate)` as the real
        /// host (API v7) does; off, they are refused like the trait defaults.
        scripted: bool,
        /// `BlockCreate` requests accepted.
        blocks_created: Vec<String>,
        /// What `selection()` returns.
        selected: Vec<codec::Handle>,
        /// The interactive command last started, for the tests to drive.
        interactive: Option<Box<dyn ocs_plugin_api::host::InteractiveCommand>>,
    }

    impl TestHost {
        fn new() -> Self {
            TestHost {
                doc: Document::default(),
                log: Vec::new(),
                single_adds: 0,
                bulk_adds: 0,
                bulk_limit: None,
                bulk_partial_once: None,
                blocked_remove: None,
                blocked_add_layer: None,
                blocked_modify_layer: None,
                scripted: false,
                blocks_created: Vec::new(),
                selected: Vec::new(),
                interactive: None,
            }
        }
    }

    impl TestHost {
        /// Register an entity's layer if the drawing lacks it, as the host's
        /// `Scene::add_entity` does (OCS #252), so it survives a DWG save.
        fn ensure_layer(&mut self, e: &EntityType) {
            let name = &e.common().layer;
            if !name.trim().is_empty() && !self.doc.layers.contains(name) {
                let mut layer = codec::tables::Layer::new(name);
                layer.set_handle(self.doc.allocate_handle());
                let _ = self.doc.layers.add(layer);
            }
        }
    }

    impl HostApi for TestHost {
        fn tab_index(&self) -> usize {
            0
        }
        fn document(&self) -> &Document {
            &self.doc
        }
        fn document_mut(&mut self) -> &mut Document {
            &mut self.doc
        }
        fn add_entity(&mut self, entity: EntityType) -> codec::Handle {
            self.single_adds += 1;
            self.ensure_layer(&entity);
            self.doc.add_entity(entity).expect("add_entity")
        }
        fn add_entities(&mut self, entities: Vec<EntityType>) -> Vec<codec::Handle> {
            self.bulk_adds += 1;
            if self.bulk_limit.is_some_and(|limit| self.bulk_adds > limit) {
                return Vec::new();
            }
            let take = self.bulk_partial_once.take().unwrap_or(entities.len());
            entities
                .into_iter()
                .take(take)
                .map(|e| {
                    self.ensure_layer(&e);
                    self.doc.add_entity(e).expect("add_entity")
                })
                .collect()
        }
        fn remove_entity(&mut self, handle: codec::Handle) -> bool {
            if self.blocked_remove == Some(handle) { return false; }
            if self.doc.get_entity(handle).is_none() { return false; }
            self.doc.remove_entity(handle);
            true
        }
        fn bump_geometry(&mut self) {}
        fn add_layer(&mut self, config: LayerConfig) -> Option<codec::Handle> {
            if !self.scripted || self.doc.layers.contains(&config.name)
                || self.blocked_add_layer.as_deref() == Some(config.name.as_str()) {
                return None;
            }
            let mut layer = codec::tables::Layer::new(&config.name);
            let handle = self.doc.allocate_handle();
            layer.set_handle(handle);
            if let Some(c) = config.color {
                layer.color = c;
            }
            if let Some(lt) = config.linetype {
                layer.line_type = lt;
            }
            self.doc.layers.add(layer).ok()?;
            Some(handle)
        }
        fn modify_layer(&mut self, config: LayerConfig) -> bool {
            if self.blocked_modify_layer.as_deref() == Some(config.name.as_str()) {
                return false;
            }
            let Some(layer) = self.doc.layers.get_mut(&config.name) else {
                return false;
            };
            if let Some(color) = config.color {
                layer.color = color;
            }
            if let Some(line_type) = config.linetype {
                layer.line_type = line_type;
            }
            true
        }
        fn table_operation(&mut self, operation: TableOperation) -> Result<codec::Handle, String> {
            match operation {
                TableOperation::LayerDelete { name, erase_objects: false } if self.scripted => {
                    if self.doc.entities().any(|entity| entity.common().layer == name) {
                        return Err(format!("layer {name:?} has entities"));
                    }
                    self.doc.layers.remove(&name).map(|layer| layer.handle())
                        .ok_or_else(|| format!("layer {name:?} does not exist"))
                }
                TableOperation::BlockCreate { name, entities, erase_originals, .. } if self.scripted => {
                    if self.doc.block_records.get(&name).is_some() {
                        return Err(format!("block {name:?} already exists"));
                    }
                    if entities.is_empty() {
                        return Err("a block needs at least one entity".into());
                    }
                    let mut br = codec::tables::BlockRecord::new(&name);
                    let handle = self.doc.allocate_handle();
                    br.set_handle(handle);
                    self.doc.block_records.add(br).map_err(|e| e.to_string())?;
                    if erase_originals {
                        for h in entities {
                            self.doc.remove_entity(h);
                        }
                    }
                    self.blocks_created.push(name);
                    Ok(handle)
                }
                _ => Err("table operations are not supported by this host".into()),
            }
        }
        fn read_record(
            &self,
            handle: codec::Handle,
            app_name: &str,
        ) -> Option<&ExtendedDataRecord> {
            self.doc
                .get_entity(handle)?
                .common()
                .extended_data
                .get_record(app_name)
        }
        fn write_record(&mut self, handle: codec::Handle, record: ExtendedDataRecord) -> bool {
            // Mirror the host's ensure_app_id contract (OCS #249).
            if !self.doc.app_ids.contains(&record.application_name) {
                let mut app = AppId::new(&record.application_name);
                app.set_handle(self.doc.allocate_handle());
                let _ = self.doc.app_ids.add(app);
            }
            // Replace any record for the same app, as the host does.
            match self.doc.get_entity_mut(handle) {
                Some(e) => {
                    let xd = &mut e.common_mut().extended_data;
                    let kept: Vec<_> = xd
                        .records()
                        .iter()
                        .filter(|r| r.application_name != record.application_name)
                        .cloned()
                        .collect();
                    xd.clear();
                    for r in kept {
                        xd.add_record(r);
                    }
                    xd.add_record(record);
                    true
                }
                None => false,
            }
        }
        fn remove_record(&mut self, _handle: codec::Handle, _app_name: &str) -> bool {
            false
        }
        fn push_undo(&mut self, _label: &str) {}
        fn set_dirty(&mut self) {}
        fn push_info(&mut self, msg: &str) {
            self.log.push(msg.to_string());
        }
        fn push_output(&mut self, msg: &str) {
            self.log.push(msg.to_string());
        }
        fn push_error(&mut self, msg: &str) {
            self.log.push(format!("ERROR: {msg}"));
        }
        fn start_interactive(
            &mut self,
            command: Box<dyn ocs_plugin_api::host::InteractiveCommand>,
        ) {
            self.interactive = Some(command);
        }
        fn selection(&self) -> Vec<codec::Handle> {
            self.selected.clone()
        }
        fn plugin_state_any(
            &self,
            _plugin_id: &str,
        ) -> Option<&(dyn std::any::Any + Send + Sync)> {
            None
        }
        fn plugin_state_any_mut(
            &mut self,
            _plugin_id: &str,
        ) -> Option<&mut (dyn std::any::Any + Send + Sync)> {
            None
        }
        fn ensure_plugin_state_any(
            &mut self,
            _plugin_id: &'static str,
            _init: &mut dyn FnMut() -> Box<dyn std::any::Any + Send + Sync>,
        ) -> Option<&mut (dyn std::any::Any + Send + Sync)> {
            // Like the out-of-process host: no host-side plugin state (the
            // plugin keeps its own in crate::state).
            None
        }
        fn document_reader(&self) -> Box<dyn ocs_plugin_api::host::DocumentReader + '_> {
            unimplemented!("not exercised by these tests")
        }
    }


    /// Write `n` PNEZD rows to a temp file and return its path.
    fn pnezd_file(tag: &str, n: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("ls_pnezd_{tag}_{}.csv", std::process::id()));
        let mut text = String::new();
        for i in 1..=n {
            let code = ["IP", "TOPO", "EP"][i % 3];
            text.push_str(&format!("{i},{},{},{},{code}\n", 5000.0 + i as f64, 1000.0 + (i % 97) as f64, 100.0));
        }
        std::fs::write(&path, text).expect("write pnezd");
        path
    }

    /// #89: order keywords are read before the path (as the ribbon's
    /// "Import PENZD" picker sends them) as well as after it.
    #[test]
    fn pnezd_args_take_keywords_on_either_side() {
        let a = pnezd_args("PENZD /tmp/my points.csv");
        assert_eq!(a.path, "/tmp/my points.csv");
        assert_eq!(a.fmt, pnezd::Format::penzd());

        let a = pnezd_args("/tmp/my points.csv penzd detail Preview");
        assert_eq!(a.path, "/tmp/my points.csv");
        assert_eq!(a.fmt, pnezd::Format::penzd());
        assert!(a.detail && a.preview);

        let a = pnezd_args("penzd preview C:\\Survey\\job 1.txt");
        assert_eq!(a.path, "C:\\Survey\\job 1.txt");
        assert_eq!(a.fmt, pnezd::Format::penzd());
        assert!(a.preview && !a.detail);

        // A lone word is the path, and words inside the path are left alone.
        assert_eq!(pnezd_args("penzd").path, "penzd");
        let a = pnezd_args("/data/penzd exports/pts.csv");
        assert_eq!(a.path, "/data/penzd exports/pts.csv");
        assert_eq!(a.fmt, pnezd::Format::pnezd());
    }

    /// #89: the "Import PENZD" button dispatches `LS_PNEZD PENZD <path>`, and
    /// that reads the second column as easting.
    #[test]
    fn penzd_button_imports_easting_first() {
        use ocs_plugin_api::ribbon::{CadModule, ModuleEvent, RibbonItem, ToolDef};
        let _lock = finish_lock();
        let src = std::env::temp_dir().join(format!("ls_penzd_btn_{}.csv", std::process::id()));
        std::fs::write(&src, "1,1000.000,5000.000,100.00,IP\n2,1036.000,5010.000,101.25,IP\n").unwrap();

        let command = crate::ribbon::LandSurveyModule
            .ribbon_groups()
            .iter()
            .flat_map(|g| g.tools.iter())
            .find_map(|t| match t {
                RibbonItem::LargeTool(ToolDef {
                    id: "LS_PENZD",
                    event: ModuleEvent::PluginFileDialog { command, .. },
                    ..
                }) => Some(command.clone()),
                _ => None,
            })
            .expect("Import PENZD button");
        let mut host = TestHost::new();
        assert!(dispatch_verb(&mut host, "LS_PNEZD", &format!("{command} {}", src.display())));
        let _ = std::fs::remove_file(&src);

        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        let points = survey_points(&host);
        assert_eq!(points.len(), 2, "{:?}", host.log);
        let p1 = &points.iter().find(|(_, p)| p.number == "1").unwrap().1;
        assert_eq!((p1.easting, p1.northing), (1000.0, 5000.0));
    }

    /// #38: a large import goes through `add_entities` in chunks, with no
    /// per-entity round trips, and every point keeps exactly one tag (the
    /// APPID re-write on the first point must replace, not duplicate).
    #[test]
    fn pnezd_import_is_batched_and_keeps_tags() {
        let _lock = finish_lock();
        let n = 6_000; // with labels, 12 000 entities: three chunks
        let src = pnezd_file("batch", n);
        let mut host = TestHost::new();
        import_pnezd(&mut host, &format!("LS_PNEZD {}", src.display()));
        let _ = std::fs::remove_file(&src);

        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l.contains(&format!("imported {n} labeled point(s)"))), "{:?}", host.log);
        assert_eq!(host.single_adds, 0, "per-entity add_entity calls are back");
        assert_eq!(host.bulk_adds, (2 * n).div_ceil(crate::batch::CHUNK));
        assert!(host.doc.app_ids.contains(XDATA_POINT), "APPID not registered");

        let mut seen = 0;
        for e in host.doc.entities() {
            if let EntityType::Point(_) = e {
                let records = e.common().extended_data.records();
                assert_eq!(records.iter().filter(|r| r.application_name == XDATA_POINT).count(), 1);
                seen += 1;
            }
        }
        assert_eq!(seen, n);

        // The tag on a batched point survives DWG save and reopen.
        let first = host
            .doc
            .entities()
            .find(|e| matches!(e, EntityType::Point(_)))
            .map(|e| e.common().handle)
            .expect("a point");
        let bytes = DwgWriter::write_to_vec(&host.doc).expect("dwg write");
        let rt = DwgReader::from_stream(Cursor::new(bytes)).read().expect("dwg read");
        let tag = named_tag(rt.get_entity(first).expect("point after reopen"), XDATA_POINT);
        assert_eq!(tag, Some(("1".to_string(), "TOPO".to_string())));
    }

    /// #38 follow-up: a label carries its point's data, so selecting the label
    /// (the obvious thing to click) shows the point, its description and its
    /// elevation; LS_POINTLABEL chooses the fields, each on its own layer, and
    /// redraws them without doubling.
    #[test]
    fn point_labels_carry_point_data_and_are_configurable() {
        let _lock = finish_lock();
        crate::state::state().label_fields = crate::state::LabelFields::default();
        let dir = std::env::temp_dir().join(format!("ls_labels_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("pts.csv");
        // The five points from the #38 thread.
        std::fs::write(
            &src,
            "1,5000.000,1000.000,100.00,IP\n2,5100.250,1020.500,101.25,IP\n3,5050.000,1100.000,99.80,TREE\n\
             4,4990.100,1080.400,100.40,CP\n5,5025.000,1050.000,100.10,CP\n",
        )
        .unwrap();
        let mut host = TestHost::new();
        import_pnezd(&mut host, &format!("LS_PNEZD {}", src.display()));

        let labels = |host: &TestHost| -> Vec<(String, String, Vec<String>)> {
            let mut v: Vec<_> = host
                .doc
                .entities()
                .filter_map(|e| match e {
                    EntityType::Text(t) => {
                        let rec = e.common().extended_data.get_record(XDATA_LABEL)?;
                        let vals = rec
                            .values
                            .iter()
                            .filter_map(|v| match v {
                                XDataValue::String(s) => Some(s.clone()),
                                _ => None,
                            })
                            .collect();
                        Some((t.value.clone(), e.common().layer.clone(), vals))
                    }
                    _ => None,
                })
                .collect();
            v.sort();
            v
        };
        // By default: the number only, on LS-PTNUM, carrying the point's data.
        let got = labels(&host);
        assert_eq!(got.len(), 5);
        assert_eq!(got[0], ("1".into(), "LS-PTNUM".into(), vec!["1".into(), "IP".into(), "100.00".into(), "number".into()]));
        // The text height Travis saw: the survey's extent / 40.
        let t = host.doc.entities().find_map(|e| match e {
            EntityType::Text(t) if t.value == "1" => Some(t.height),
            _ => None,
        });
        assert!((t.unwrap() - 110.15 / 40.0).abs() < 1e-9);
        // And the point itself carries the elevation as its Z.
        assert!(host.doc.entities().any(|e| matches!(e, EntityType::Point(p) if p.location.z == 100.0)));

        point_label_cmd(&mut host, "LS_POINTLABEL ALL");
        let got = labels(&host);
        assert_eq!(got.len(), 15, "{got:?}");
        assert!(got.iter().any(|l| l.0 == "101.25" && l.1 == "LS-PTELEV"));
        assert!(got.iter().any(|l| l.0 == "TREE" && l.1 == "LS-PTDESC"));
        assert!(host.log.last().unwrap().contains("5 point(s) labelled with number, elevation, description (15 label(s)); replaced 5"), "{:?}", host.log);

        point_label_cmd(&mut host, "LS_POINTLABEL desc");
        assert_eq!(labels(&host).len(), 5);
        assert!(labels(&host).iter().all(|l| l.1 == "LS-PTDESC"));
        // Later imports follow the choice.
        let more = dir.join("more.csv");
        std::fs::write(&more, "6,5000,1200,90,FH\n").unwrap();
        import_pnezd(&mut host, &format!("LS_PNEZD {}", more.display()));
        assert!(labels(&host).iter().any(|l| l.0 == "FH"));

        point_label_cmd(&mut host, "LS_POINTLABEL NONE");
        assert!(labels(&host).is_empty());
        host.log.clear();
        point_label_cmd(&mut host, "LS_POINTLABEL");
        assert!(host.log[0].starts_with("LS_POINTLABEL: points are labelled with nothing."), "{:?}", host.log);
        point_label_cmd(&mut host, "LS_POINTLABEL sideways");
        assert!(host.log.last().unwrap().starts_with("Usage: LS_POINTLABEL"));
        crate::state::state().label_fields = crate::state::LabelFields::default();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When the host drops a chunk, the import says so and counts only the
    /// points that landed.
    #[test]
    fn pnezd_import_reports_a_refused_chunk() {
        let _lock = finish_lock();
        let n = 6_000;
        let src = pnezd_file("short", n);
        let mut host = TestHost::new();
        host.bulk_limit = Some(1);
        import_pnezd(&mut host, &format!("LS_PNEZD {}", src.display()));
        let _ = std::fs::remove_file(&src);

        let accepted = crate::batch::CHUNK;
        assert!(
            host.log.iter().any(|l| l.contains(&format!("accepted {accepted} of {} entities", 2 * n))),
            "{:?}",
            host.log
        );
        // Point + label per row: the first chunk holds half as many points.
        assert!(host.log.iter().any(|l| l.contains(&format!("imported {} labeled point(s)", accepted / 2))), "{:?}", host.log);
    }

    /// LS_FINISH connects imported points by their codes, replaces its own
    /// figures when re-run, and exports them as LandXML plan features.
    /// LS_FINISH reads the process-global code library; tests that run it
    /// take this lock so one test's library never leaks into another.
    static FINISH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn finish_lock() -> std::sync::MutexGuard<'static, ()> {
        FINISH_LOCK.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn finish_draws_figures_and_reruns_cleanly() {
        let _lock = finish_lock();
        let dir = std::env::temp_dir().join(format!("ls_finish_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("pts.csv");
        std::fs::write(
            &src,
            "1,100,200,10,TH CN\n2,100,210,10,ER1\n3,105,210,10,G\n4,110,210,10,ER1\n\
             5,110,220,10,BLDG1 STUCCO\n6,115,220,10,BLDG1\n7,115,225,10,BLDG1\n\
             8,110,225,10,BLDG1 CLS\n9,120,210,10,ER1\n10,99,99,10,FE1\n",
        )
        .unwrap();
        let mut host = TestHost::new();
        import_pnezd(&mut host, &format!("LS_PNEZD {}", src.display()));

        let figures = |host: &TestHost| -> Vec<(String, String, usize, bool)> {
            host.doc
                .entities()
                .filter_map(|e| match e {
                    EntityType::LwPolyline(pl) => named_tag(e, XDATA_FIGURE)
                        .map(|(s, _)| (s, e.common().layer.clone(), pl.vertices.len(), pl.is_closed)),
                    _ => None,
                })
                .collect()
        };

        finish(&mut host, "LS_FINISH preview");
        assert!(figures(&host).is_empty(), "preview drew");
        assert!(host.log.iter().any(|l| l.starts_with("LS_FINISH preview: 2 figure(s) from 10 point(s)")), "{:?}", host.log);

        finish(&mut host, "LS_FINISH lines");
        let mut got = figures(&host);
        got.sort();
        assert_eq!(
            got,
            [
                ("BLDG1".to_string(), "LS-LN-BLDG".to_string(), 4, true),
                ("ER1".to_string(), "LS-LN-ER".to_string(), 3, false),
            ]
        );
        assert!(host.log.iter().any(|l| l == "LS_FINISH: FE1: only one point (10), no line drawn"), "{:?}", host.log);
        // ER1 runs 2 → 4 → 9 in shot order, in plan coordinates.
        let er1 = host
            .doc
            .entities()
            .find_map(|e| match e {
                EntityType::LwPolyline(pl) if named_tag(e, XDATA_FIGURE).is_some_and(|t| t.0 == "ER1") => Some(pl.clone()),
                _ => None,
            })
            .unwrap();
        let xy: Vec<(f64, f64)> = er1.vertices.iter().map(|v| (v.location.x, v.location.y)).collect();
        assert_eq!(xy, [(210.0, 100.0), (210.0, 110.0), (210.0, 120.0)]);

        // Recode point 10 onto ER1 and re-run: one ER1, now four points, and
        // no doubled figures.
        for e in host.doc.entities_mut() {
            if named_tag(e, XDATA_POINT).is_some_and(|t| t.0 == "10") {
                let mut rec = ExtendedDataRecord::new(XDATA_POINT);
                rec.add_value(XDataValue::String("10".into()));
                rec.add_value(XDataValue::String("ER1".into()));
                let xd = &mut e.common_mut().extended_data;
                xd.clear();
                xd.add_record(rec);
            }
        }
        finish(&mut host, "LS_FINISH");
        let mut got = figures(&host);
        got.sort();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[1].2, 4);
        assert!(host.log.iter().any(|l| l.contains("Replaced 2 figure(s)")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l == "LS_FINISH: no symbols; no point's code has one."), "{:?}", host.log);

        let out = dir.join("out.xml");
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} features", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let mut names: Vec<_> = back.features.iter().map(|f| f.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["BLDG1", "ER1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_xyz_mode_and_bad_args() {
        let _lock = finish_lock();
        let dir = std::env::temp_dir().join(format!("ls_finish_xyz_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("pts.csv");
        // Shot out of number order; XYZ coding joins by point number.
        std::fs::write(&src, "3,0,10,0,ZCURB\n1,0,0,0,ZCURB\n2,0,5,0,ZCURB\n4,0,15,0,CURB\n").unwrap();
        let mut host = TestHost::new();
        import_pnezd(&mut host, &format!("LS_PNEZD {}", src.display()));
        finish(&mut host, "LS_FINISH lines mode=xyz order=number");
        let pl = host
            .doc
            .entities()
            .find_map(|e| match e {
                EntityType::LwPolyline(pl) => Some(pl.clone()),
                _ => None,
            })
            .expect("a figure");
        let xs: Vec<f64> = pl.vertices.iter().map(|v| v.location.x).collect();
        assert_eq!(xs, [0.0, 5.0, 10.0, 15.0]);

        host.log.clear();
        finish(&mut host, "LS_FINISH sideways");
        assert!(host.log[0].starts_with("Usage: LS_FINISH"), "{:?}", host.log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With an AutoMAP library loaded, LS_FINISH connects the library's
    /// CONNECT codes and draws them with its layer, colour, linetype, width and
    /// 2D/3D settings.
    #[test]
    fn finish_uses_the_code_library() {
        let _lock = finish_lock();
        let dir = std::env::temp_dir().join(format!("ls_finish_lib_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lib = dir.join("lib.csv");
        std::fs::write(
            &lib,
            "\u{feff}KEY,SYMBOL,CONNECT,LINE LAYER,LINE TYPE,COLOR,2D,PLINE WIDTH\n\
             TC,,1,CURB TOP,,5,0,0\n\
             SHED,,1,BUILDING,HIDDEN,3,1,0.25\n\
             CL,,1,,CENTER,256,1,0\n\
             OIP,BLOCKS\\ICM_FSIP.DWG,0,,,255,1,0\n",
        )
        .unwrap();
        let src = dir.join("pts.csv");
        std::fs::write(
            &src,
            "1,100,200,10,TC\n2,100,210,11,TC\n3,105,210,10,OIP\n4,110,210,12,TC\n\
             5,0,0,0,SHED\n6,0,5,0,SHED\n7,5,5,0,SHED CLS\n8,50,50,0,CL\n9,60,50,0,CL\n10,1,1,1,G\n",
        )
        .unwrap();
        let mut host = TestHost::new();
        // HIDDEN is loaded in this drawing, CENTER is not.
        let mut hidden = codec::tables::LineType::new("HIDDEN");
        hidden.set_handle(host.doc.allocate_handle());
        host.doc.line_types.add(hidden).unwrap();
        import_pnezd(&mut host, &format!("LS_PNEZD {}", src.display()));

        library_cmd(&mut host, &format!("LS_LIBRARY LOAD {}", lib.display()));
        assert!(host.log.iter().any(|l| l.contains("loaded lib.csv: 4 code(s), 3 connect into linework, 1 with a symbol")), "{:?}", host.log);
        finish(&mut host, "LS_FINISH lines");
        library_cmd(&mut host, "LS_LIBRARY");
        library_cmd(&mut host, "LS_LIBRARY RESET");

        // TC: 3D, its elevations kept, on CURB TOP, colour 5.
        let tc = host
            .doc
            .entities()
            .find_map(|e| match e {
                EntityType::Polyline3D(pl) => Some((pl.clone(), e.common().clone())),
                _ => None,
            })
            .expect("a 3D TC figure");
        let zs: Vec<f64> = tc.0.vertices.iter().map(|v| v.position.z).collect();
        assert_eq!(zs, [10.0, 11.0, 12.0]);
        assert_eq!((tc.1.layer.as_str(), tc.1.color), ("CURB TOP", Color::from_index(5)));
        // SHED: 2D, closed, width 0.25, the loaded HIDDEN linetype.
        let lw = |key: &str| {
            host.doc
                .entities()
                .find_map(|e| match e {
                    EntityType::LwPolyline(pl) if named_tag(e, XDATA_FIGURE).is_some_and(|t| t.0 == key) => {
                        Some((pl.clone(), e.common().clone()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no {key} figure"))
        };
        let (shed, common) = lw("SHED");
        assert!(shed.is_closed);
        assert_eq!(shed.constant_width, 0.25);
        assert_eq!((common.layer.as_str(), common.linetype.as_str()), ("BUILDING", "HIDDEN"));
        // CL: no layer in the library, by-layer colour, CENTER not loaded.
        let (_, common) = lw("CL");
        assert_eq!(common.layer, "LS-LN-CL");
        assert_eq!(common.color, Color::ByLayer);
        assert_ne!(common.linetype, "CENTER");
        let log = host.log.join("\n");
        assert!(log.contains("linetype(s) CENTER are not loaded"), "{log}");
        assert!(log.contains("3 figure(s) from 10 point(s), string-numbered codes, shot order, library lib.csv"), "{log}");
        assert!(log.contains("not in the library, so not connected: G (1)"), "{log}");
        assert!(log.contains("SHED         lines on BUILDING, HIDDEN, colour 3"), "{log}");
        assert!(log.contains("OIP          symbol BLOCKS\\ICM_FSIP.DWG"), "{log}");
        assert!(log.contains("LS_LIBRARY: cleared"), "{log}");

        // Styled figures survive a DWG save and reopen.
        let bytes = DwgWriter::write_to_vec(&host.doc).expect("dwg write");
        let rt = DwgReader::from_stream(Cursor::new(bytes)).read().expect("dwg read");
        let tc_back = rt.get_entity(tc.1.handle).expect("TC after reopen");
        assert!(matches!(tc_back, EntityType::Polyline3D(pl) if pl.vertices.len() == 3));
        assert_eq!(tc_back.common().layer, "CURB TOP");
        assert_eq!(named_tag(tc_back, XDATA_FIGURE).map(|t| t.0), Some("TC".to_string()));
        let shed_back = rt.get_entity(common_handle_of(&host, "SHED")).expect("SHED after reopen");
        assert!(shed_back.common().linetype.eq_ignore_ascii_case("HIDDEN"), "{:?}", shed_back.common().linetype);

        // The 3D figure exports as a plan feature with the 2D ones.
        let out = dir.join("out.xml");
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} features", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let mut names: Vec<_> = back.features.iter().map(|f| f.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["CL", "SHED", "TC"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// PNEZD rows coded with monuments, imported into a fresh test host.
    fn monument_host(scripted: bool) -> (TestHost, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ls_sym_{scripted}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("pts.csv");
        std::fs::write(
            &src,
            "1,100,200,10,OIP LOT 28\n2,100,210,10,IP\n3,105,210,10,OCM\n4,110,210,10,G\n\
             5,120,220,10,FE1\n6,120,230,10,FE1\n7,130,230,10,OIP\n",
        )
        .unwrap();
        let mut host = TestHost::new();
        host.scripted = scripted;
        import_pnezd(&mut host, &format!("LS_PNEZD {}", src.display()));
        host.log.clear();
        (host, dir)
    }

    fn symbol_tags(host: &TestHost) -> Vec<(String, String, String, String)> {
        let mut out: Vec<_> = host
            .doc
            .entities()
            .filter_map(|e| {
                let rec = e.common().extended_data.get_record(XDATA_SYMBOL)?;
                let v: Vec<String> = rec
                    .values
                    .iter()
                    .filter_map(|v| match v {
                        XDataValue::String(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect();
                Some((v[0].clone(), v[2].clone(), e.common().layer.clone(), format!("{:?}", std::mem::discriminant(e))))
            })
            .collect();
        out.sort();
        out
    }

    /// With block support, each symbol is defined once (in plotted mm) and
    /// inserted at the plot scale; a re-run reuses the blocks.
    #[test]
    fn finish_symbols_as_blocks() {
        let _lock = finish_lock();
        crate::state::state().code_library = None;
        let (mut host, dir) = monument_host(true);
        finish(&mut host, "LS_FINISH symbols scale=1000");
        assert_eq!(host.blocks_created, ["LS-SYM-FSIP", "LS-SYM-PSIP", "LS-SYM-CM"]);
        let inserts: Vec<(String, f64, String)> = host
            .doc
            .entities()
            .filter_map(|e| match e {
                EntityType::Insert(i) => Some((i.block_name.clone(), i.x_scale(), e.common().layer.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(inserts.len(), 4, "{inserts:?}");
        assert!(inserts.iter().all(|(_, k, l)| (*k - 1.0).abs() < 1e-12 && l == "LS-SYM"), "{inserts:?}");
        // The block's parts were erased from model space once defined.
        assert!(!host.doc.entities().any(|e| matches!(e, EntityType::Solid(_) | EntityType::Circle(_))));
        let log = host.log.join("\n");
        assert!(log.contains("4 symbol(s) as blocks at 1:1000."), "{log}");
        assert!(log.contains("FSIP      2  found standard iron post (Type 5)"), "{log}");
        assert!(log.contains("CM        1  found control monument"), "{log}");

        host.log.clear();
        finish(&mut host, "LS_FINISH symbols scale=1000");
        assert_eq!(host.blocks_created.len(), 3, "blocks re-created");
        assert_eq!(symbol_tags(&host).len(), 4);
        assert!(host.log[0].contains("Replaced 4 symbol entit(ies)"), "{:?}", host.log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without block support, symbols are plain geometry at drawing size,
    /// every piece tagged, and a re-run replaces them all.
    #[test]
    fn finish_symbols_fall_back_to_geometry() {
        let _lock = finish_lock();
        crate::state::state().code_library = None;
        let (mut host, dir) = monument_host(false);
        finish(&mut host, "LS_FINISH symbols scale=1000");
        let log = host.log.join("\n");
        assert!(log.contains("could not define symbol blocks"), "{log}");
        assert!(log.contains("4 symbol(s) as plain geometry at 1:1000."), "{log}");
        // The placed iron post (point 2): a 2.5 mm circle at 1:1000.
        let circle = host
            .doc
            .entities()
            .find_map(|e| match e {
                EntityType::Circle(c) if named_tag(e, XDATA_SYMBOL).is_some_and(|t| t.0 == "2") => Some(c.clone()),
                _ => None,
            })
            .expect("placed iron post");
        assert_eq!((circle.center.x, circle.center.y, circle.radius), (210.0, 100.0, 1.25));
        // The found one is a donut with no hole.
        let disc = host
            .doc
            .entities()
            .find_map(|e| match e {
                EntityType::LwPolyline(l) if named_tag(e, XDATA_SYMBOL).is_some_and(|t| t.0 == "1") => Some(l.clone()),
                _ => None,
            })
            .expect("found iron post");
        assert!(disc.is_closed && disc.vertices.len() == 2 && (disc.constant_width - 1.25).abs() < 1e-12);
        // No temporary block parts were left behind.
        let tagged = symbol_tags(&host).len();
        let untagged_solids = host
            .doc
            .entities()
            .filter(|e| matches!(e, EntityType::Solid(_) | EntityType::Circle(_)) && named_tag(e, XDATA_SYMBOL).is_none())
            .count();
        assert_eq!(untagged_solids, 0);

        finish(&mut host, "LS_FINISH symbols scale=1000");
        assert_eq!(symbol_tags(&host).len(), tagged, "symbols doubled on re-run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A library's SYMBOL, SYM LAYER and SYM SCALE drive the symbols, symbol
    /// drawings that are not built in are reported, and a figure layer the
    /// library styles is created with its colour.
    #[test]
    fn finish_symbols_from_library() {
        let _lock = finish_lock();
        let (mut host, dir) = monument_host(true);
        let lib = dir.join("lib.csv");
        std::fs::write(
            &lib,
            "KEY,SYMBOL,SYM SCALE,SYM LAYER,CONNECT,LINE LAYER,COLOR,2D\n\
             OIP,BLOCKS\\ICM_FSIP.DWG,2,BLOCK,0,,255,1\n\
             OCM,BLOCKS\\MY_POST.DWG,1,BLOCK,0,,255,1\n\
             FE,,0,,1,FENCE,1,1\n",
        )
        .unwrap();
        library_cmd(&mut host, &format!("LS_LIBRARY LOAD {}", lib.display()));
        finish(&mut host, "LS_FINISH scale=500");
        library_cmd(&mut host, "LS_LIBRARY RESET");

        let inserts: Vec<(String, f64, String)> = host
            .doc
            .entities()
            .filter_map(|e| match e {
                EntityType::Insert(i) => Some((i.block_name.clone(), i.x_scale(), e.common().layer.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(inserts, vec![("LS-SYM-FSIP".to_string(), 1.0, "BLOCK".to_string()); 2]);
        let log = host.log.join("\n");
        assert!(log.contains("no built-in symbol for BLOCKS\\MY_POST.DWG"), "{log}");
        assert!(log.contains("created layer(s) FENCE with the library's colour"), "{log}");
        let fence = host.doc.layers.get("FENCE").expect("FENCE layer");
        assert_eq!(fence.color, Color::from_index(1));
        // The figure itself stays by layer.
        let fe = host
            .doc
            .entities()
            .find(|e| named_tag(e, XDATA_FIGURE).is_some_and(|t| t.0 == "FE1"))
            .expect("FE1");
        assert_eq!(fe.common().color, Color::ByLayer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Handle of the LS_FINISH figure whose string is `key`.
    fn common_handle_of(host: &TestHost, key: &str) -> codec::Handle {
        host.doc
            .entities()
            .find(|e| named_tag(e, XDATA_FIGURE).is_some_and(|t| t.0 == key))
            .map(|e| e.common().handle)
            .unwrap_or_else(|| panic!("no {key} figure"))
    }

    #[test]
    fn library_command_rejects_bad_input() {
        let _lock = finish_lock();
        let mut host = TestHost::new();
        library_cmd(&mut host, "LS_LIBRARY LOAD");
        library_cmd(&mut host, "LS_LIBRARY FROB");
        assert!(host.log.iter().all(|l| l.starts_with("Usage: LS_LIBRARY")), "{:?}", host.log);
        let bad = std::env::temp_dir().join(format!("ls_badlib_{}.csv", std::process::id()));
        std::fs::write(&bad, "NAME,X\nA,1\n").unwrap();
        library_cmd(&mut host, &format!("LS_LIBRARY LOAD {}", bad.display()));
        let _ = std::fs::remove_file(&bad);
        assert!(host.log.last().unwrap().contains("not a usable AutoMAP library: no KEY column"), "{:?}", host.log);
        assert!(crate::state::state().code_library.is_none());
    }

    /// Register the LANDSURVEY_* APPIDs with real handles, as the fixed host
    /// `ensure_app_id` does on `write_record` (OCS #249). A standalone test
    /// document has no host, so the writer needs this done by hand for the
    /// EED app references to resolve.
    fn register_ls_app_ids(doc: &mut Document) {
        for name in [XDATA_POINT, XDATA_PLAN, XDATA_SURFACE, XDATA_PARCEL, XDATA_FEATURE, XDATA_FIGURE, XDATA_SYMBOL, XDATA_LABEL] {
            if !doc.app_ids.contains(name) {
                let mut app = AppId::new(name);
                app.set_handle(doc.allocate_handle());
                let _ = doc.app_ids.add(app);
            }
        }
    }

    /// Imperial LandXML with two points (one via pntRef), a lot whose east side
    /// is a CCW half circle, a fence plan feature and a one-triangle TIN.
    const LANDXML_DOC: &str = r#"<?xml version="1.0"?>
<LandXML version="1.2">
  <Units><Imperial linearUnit="USSurveyFoot"/></Units>
  <CgPoints>
    <CgPoint name="101" code="IP" desc="IP found">100 200 10.5</CgPoint>
    <CgPoint name="102" code="CB">100 220 9.25</CgPoint>
  </CgPoints>
  <Parcels>
    <Parcel name="Lot 1" area="557.079633">
      <Center>110 210</Center>
      <CoordGeom>
        <Line><Start pntRef="101"/><End pntRef="102"/></Line>
        <Curve rot="ccw"><Start>100 220</Start><Center>110 220</Center><End>120 220</End></Curve>
        <Line><Start>120 220</Start><End>120 200</End></Line>
        <Line><Start>120 200</Start><End>100 200</End></Line>
      </CoordGeom>
    </Parcel>
  </Parcels>
  <PlanFeatures>
    <PlanFeature name="FENCE"><CoordGeom><IrregularLine><PntList2D>0 0 0 10 5 10</PntList2D></IrregularLine></CoordGeom></PlanFeature>
  </PlanFeatures>
  <Surfaces><Surface name="LXRT"><Definition surfType="TIN">
    <Pnts><P id="1">0 0 1</P><P id="2">0 10 2</P><P id="3">10 0 3</P></Pnts>
    <Faces><F>1 2 3</F></Faces>
  </Definition></Surface></Surfaces>
</LandXML>"#;

    /// LS_LANDXML imports points, parcels, features and surfaces; LS_LANDXMLOUT
    /// writes them back out and the result reads back identically. One test,
    /// because the last-imported LandXML units live in process-global state.
    #[test]
    fn landxml_import_export_roundtrip() {
        let _lock = finish_lock();
        let dir = std::env::temp_dir().join(format!("ls_lx_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let src = dir.join("in file.xml"); // a space in the path
        std::fs::write(&src, LANDXML_DOC).expect("write fixture");

        // preview: reports, draws nothing.
        let mut host = TestHost::new();
        import_landxml(&mut host, &format!("LS_LANDXML {} preview", src.display()));
        assert_eq!(host.doc.entities().count(), 0);
        assert!(host.log.iter().any(|l| l.contains("2 point(s), 1 parcel(s)")), "{:?}", host.log);

        // A kind filter imports only that kind.
        let mut host = TestHost::new();
        import_landxml(&mut host, &format!("LS_LANDXML {} parcels", src.display()));
        assert!(host.doc.entities().all(|e| !matches!(e, EntityType::Point(_) | EntityType::Mesh(_))));

        let mut host = TestHost::new();
        import_landxml(&mut host, &format!("LS_LANDXML {}", src.display()));
        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l.contains("computed area matches")), "{:?}", host.log);

        let points: Vec<_> = host
            .doc
            .entities()
            .filter_map(|e| match e {
                EntityType::Point(p) => Some((named_tag(e, XDATA_POINT).unwrap(), p.location, e.common().layer.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].0, ("101".to_string(), "IP found".to_string()));
        assert_eq!((points[0].1.x, points[0].1.y, points[0].1.z), (200.0, 100.0, 10.5));
        assert_eq!(points[0].2, "LS-PT-IP");
        // A code with no desc becomes the description.
        assert_eq!(points[1].0 .1, "CB");

        let parcel = host
            .doc
            .entities()
            .find_map(|e| match e {
                EntityType::LwPolyline(pl) if e.common().layer == "LS-PARCEL" => Some((pl.clone(), named_tag(e, XDATA_PARCEL))),
                _ => None,
            })
            .expect("parcel polyline");
        assert!(parcel.0.is_closed);
        assert_eq!(parcel.0.vertices.len(), 4);
        assert!((parcel.0.vertices[1].bulge - 1.0).abs() < 1e-12, "half circle");
        assert_eq!(parcel.1, Some(("Lot 1".to_string(), String::new())));
        assert!(host.doc.entities().any(|e| matches!(e, EntityType::Text(t)
            if t.value == "Lot 1" && e.common().layer == "LS-PARCEL-LABEL")));
        assert!(host.doc.entities().any(|e| matches!(e, EntityType::LwPolyline(_))
            && named_tag(e, XDATA_FEATURE).is_some_and(|t| t.0 == "FENCE")));
        assert!(host.doc.entities().any(|e| matches!(e, EntityType::Mesh(_))));

        // Export (units carried over from the import) and read back.
        let out = dir.join("out.xml");
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {}", out.display()));
        assert!(host.log.iter().any(|l| l.contains("(imperial)")), "{:?}", host.log);
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let orig = landxml::read_document(LANDXML_DOC);
        assert_eq!(back.units, orig.units);
        assert_eq!(back.points, orig.points);
        assert_eq!(back.parcels.len(), 1);
        assert_eq!(back.parcels[0].name, "Lot 1");
        let close = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9;
        for (a, b) in back.parcels[0].segments.iter().zip(&orig.parcels[0].segments) {
            assert!(close(a.start(), b.start()) && close(a.end(), b.end()));
            assert!((a.sweep() - b.sweep()).abs() < 1e-12);
        }
        assert!((back.parcels[0].area.unwrap() - 557.079633).abs() < 1e-5);
        assert_eq!(back.features[0].segments, orig.features[0].segments);
        let tin = back.surfaces.iter().find(|s| s.name == "LXRT").expect("surface exported");
        assert_eq!(tin.surface.nodes, orig.surfaces[0].surface.nodes);

        // A `metric` flag overrides the carried-over units.
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} points metric", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).unwrap());
        assert_eq!(back.units.map(|u| u.metric), Some(true));
        assert!(back.parcels.is_empty() && back.points.len() == 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A real Aplitop alignment (lines, arcs, 7 clothoids, a parabolic
    /// profile) survives LS_LANDXML → drawing → LS_LANDXMLOUT.
    #[test]
    fn landxml_alignment_roundtrip_through_drawing() {
        let _lock = finish_lock();
        const XML: &str =
            include_str!("../crates/landsurvey/tests/fixtures/landxml-alignments/aplitop-1.xml");
        let dir = std::env::temp_dir().join(format!("ls_lx_al_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let src = dir.join("aplitop.xml");
        std::fs::write(&src, XML).expect("write fixture");

        let mut host = TestHost::new();
        import_landxml(&mut host, &format!("LS_LANDXML {} alignments", src.display()));
        assert!(host.log.iter().any(|l| l.contains("1 alignment(s) (1 profile(s)")), "{:?}", host.log);
        let on = |layer: &str| host.doc.entities().filter(|e| e.common().layer == layer).count();
        assert_eq!(on("LS-ALIGN"), 1);
        assert_eq!(on("LS-PROF-PVI") >= 1, true);
        assert_eq!(on("LS-PROF-FG"), 1);
        // Station labels at the geometry points, e.g. the first spiral's TS.
        assert!(host.doc.entities().any(|e| matches!(e, EntityType::Text(t) if t.value == "0+049.841")));

        let out = dir.join("out.xml");
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} alignments", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let orig = landxml::read_document(XML);
        let _ = std::fs::remove_dir_all(&dir);
        let (a, b) = (&orig.alignments[0], &back.alignments[0]);
        assert_eq!((b.name.as_str(), b.sta_start), ("Horizontal", 0.0));
        assert_eq!(a.segments.len(), b.segments.len());
        for (x, y) in a.segments.iter().zip(&b.segments) {
            assert_eq!(std::mem::discriminant(x), std::mem::discriminant(y));
            assert!((x.length() - y.length()).abs() < 1e-6);
            for t in [0.25, 0.5, 0.75] {
                let (p, q) = (x.at(x.length() * t).0, y.at(y.length() * t).0);
                assert!((p[0] - q[0]).hypot(p[1] - q[1]) < 1e-6);
            }
        }
        let (alignment::ProfileData::Design(p), alignment::ProfileData::Design(q)) =
            (&a.profiles[0].data, &b.profiles[0].data)
        else {
            panic!("design profiles");
        };
        assert_eq!(p.len(), q.len());
        for (u, v) in p.iter().zip(q) {
            assert!((u.sta - v.sta).abs() < 1e-6 && (u.elev - v.elev).abs() < 1e-6);
            assert!((u.curve_len - v.curve_len).abs() < 1e-9);
        }
    }

    /// Cross sections and a ground profile draw as views and export back.
    #[test]
    fn landxml_sections_and_ground_profile_roundtrip() {
        let _lock = finish_lock();
        const XML: &str = r#"<LandXML><Units><Metric linearUnit="meter"/></Units>
<Alignments><Alignment name="CL" staStart="100">
 <CoordGeom><Line><Start>0 0</Start><End>0 200</End></Line></CoordGeom>
 <Profile><ProfSurf name="EG"><PntList2D>100 50 200 52.5 300 51</PntList2D></ProfSurf></Profile>
 <CrossSects>
  <CrossSect sta="150"><CrossSectSurf name="Existing"><PntList2D>-20 50 0 51 20 50.5</PntList2D></CrossSectSurf>
   <CrossSectSurf name="Design" desc="road"><PntList2D>-6 51.2 0 51.32 6 51.2</PntList2D></CrossSectSurf></CrossSect>
  <CrossSect sta="250"><CrossSectSurf name="Existing"><PntList2D>-20 52 20 51</PntList2D></CrossSectSurf></CrossSect>
 </CrossSects></Alignment></Alignments></LandXML>"#;
        let dir = std::env::temp_dir().join(format!("ls_lx_xs_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let src = dir.join("xs.xml");
        std::fs::write(&src, XML).expect("write");
        let mut host = TestHost::new();
        import_landxml(&mut host, &format!("LS_LANDXML {}", src.display()));
        assert!(host.log.iter().any(|l| l.contains("(1 profile(s), 2 cross section(s))")), "{:?}", host.log);
        assert_eq!(host.doc.entities().filter(|e| e.common().layer == "LS-XSEC-EG").count(), 2);
        assert!(host.doc.entities().any(|e| matches!(e, EntityType::Text(t) if t.value == "STA 0+150.000")));

        let out = dir.join("out.xml");
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} alignments", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let _ = std::fs::remove_dir_all(&dir);
        let orig = landxml::read_document(XML);
        let (a, b) = (&orig.alignments[0], &back.alignments[0]);
        assert_eq!(b.sta_start, 100.0);
        assert_eq!(a.cross_sections.len(), b.cross_sections.len());
        for (x, y) in a.cross_sections.iter().zip(&b.cross_sections) {
            assert_eq!(x.sta, y.sta);
            assert_eq!(x.surfaces.len(), y.surfaces.len());
            for (s, t) in x.surfaces.iter().zip(&y.surfaces) {
                assert_eq!((s.name.as_str(), s.desc.as_str()), (t.name.as_str(), t.desc.as_str()));
                for (u, v) in s.points.iter().zip(&t.points) {
                    assert!((u[0] - v[0]).abs() < 1e-9 && (u[1] - v[1]).abs() < 1e-9, "{u:?} {v:?}");
                }
            }
        }
        let alignment::ProfileData::Surface(eg) = &b.profiles[0].data else {
            panic!("surface profile")
        };
        assert!((eg[1][0] - 200.0).abs() < 1e-9 && (eg[1][1] - 52.5).abs() < 1e-9);
    }

    /// Lot labels carry name and area; moving the label moves the exported
    /// label point, and an unlabelled parcel exports its area centroid.
    #[test]
    fn landxml_lot_labels() {
        let _lock = finish_lock();
        let dir = std::env::temp_dir().join(format!("ls_lx_lbl_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let src = dir.join("lot.xml");
        std::fs::write(&src, LANDXML_DOC).expect("write");
        let mut host = TestHost::new();
        import_landxml(&mut host, &format!("LS_LANDXML {} parcels", src.display()));
        // Imperial file: area in square feet and acres.
        assert!(host.doc.entities().any(|e| matches!(e, EntityType::Text(t)
            if t.value == "557 sq ft (0.013 ac)")), "area label");

        // Move the name label 5 east, 3 north.
        for e in host.doc.entities_mut() {
            if let EntityType::Text(t) = e {
                if t.value == "Lot 1" {
                    t.insertion_point.x += 5.0;
                    t.insertion_point.y += 3.0;
                }
            }
        }
        let out = dir.join("out.xml");
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} parcels", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let c = back.parcels[0].center.expect("label point");
        assert!((c[0] - 215.0).abs() < 1e-9 && (c[1] - 113.0).abs() < 1e-9, "{c:?}");

        // Untagged boundary: centroid of a 30 x 20 rectangle.
        let mut host = TestHost::new();
        let rect = [(0.0, 0.0, 0.0), (30.0, 0.0, 0.0), (30.0, 20.0, 0.0), (0.0, 20.0, 0.0)];
        let mut ent = EntityType::LwPolyline(lwpolyline(&rect, true));
        ent.common_mut().layer = "LOTS".to_string();
        host.add_entity(ent);
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} parcels metric", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(back.parcels[0].center, Some([15.0, 10.0]));
    }

    /// An untagged closed LWPolyline on a property/lot layer exports as a
    /// parcel; an open one, or one on another layer, does not.
    #[test]
    fn landxml_export_untagged_property_boundary() {
        let mut host = TestHost::new();
        let square = [(0.0, 0.0, 0.0), (30.0, 0.0, 0.0), (30.0, 20.0, 0.0), (0.0, 20.0, 0.0)];
        for (layer, closed) in [("PROPERTY_LINE", true), ("PROPERTY_LINE", false), ("ROAD", true)] {
            let mut ent = EntityType::LwPolyline(lwpolyline(&square, closed));
            ent.common_mut().layer = layer.to_string();
            host.add_entity(ent);
        }
        let out = std::env::temp_dir().join(format!("ls_lx_prop_{}.xml", std::process::id()));
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} parcels metric", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let _ = std::fs::remove_file(&out);
        assert_eq!(back.parcels.len(), 1);
        assert_eq!(back.parcels[0].name, "Parcel 1");
        assert!((back.parcels[0].area.unwrap() - 600.0).abs() < 1e-9);
    }

    /// Opt-in (`LANDXML_SAMPLE`, see the engine test of the same name): the
    /// real Land Desktop subdivision survives import → drawing → export with
    /// every lot's area intact.
    #[test]
    fn landxml_sample_roundtrip_through_drawing() {
        let _lock = finish_lock();
        let Ok(path) = std::env::var("LANDXML_SAMPLE") else {
            return;
        };
        let mut host = TestHost::new();
        import_landxml(&mut host, &format!("LS_LANDXML {path} points parcels alignments"));
        let orig = landxml::read_document(&std::fs::read_to_string(&path).unwrap());
        if orig.parcels.iter().any(|p| p.area.is_some()) {
            assert!(host.log.iter().any(|l| l.contains("computed area matches")), "{:?}", host.log);
        }
        let out = std::env::temp_dir().join(format!("ls_lx_sample_{}.xml", std::process::id()));
        export_landxml(&mut host, &format!("LS_LANDXMLOUT {} points parcels alignments", out.display()));
        let back = landxml::read_document(&std::fs::read_to_string(&out).expect("exported"));
        let _ = std::fs::remove_file(&out);
        assert_eq!(back.points.len(), orig.points.len());
        assert_eq!(back.parcels.len(), orig.parcels.len());
        for (b, o) in back.parcels.iter().zip(&orig.parcels) {
            assert_eq!(b.name, o.name);
            let (ab, ao) = (landxml::chain_area(&b.segments), landxml::chain_area(&o.segments));
            assert!((ab - ao).abs() < 1e-6 * ao.max(1.0), "{}: {ab} vs {ao}", o.name);
        }
        assert_eq!(back.alignments.len(), orig.alignments.len());
        for (b, o) in back.alignments.iter().zip(&orig.alignments) {
            assert_eq!(b.name, o.name);
            assert!((b.length() - o.length()).abs() < 1e-6, "{}", o.name);
            assert_eq!(b.profiles.len(), o.profiles.len(), "{}", o.name);
            for (p, q) in b.profiles.iter().zip(&o.profiles) {
                let (p, q) = (p.points(), q.points());
                assert_eq!(p.len(), q.len());
                assert!(p.iter().zip(&q).all(|(u, v)| (u[0] - v[0]).abs() < 1e-6 && (u[1] - v[1]).abs() < 1e-6));
            }
            assert_eq!(b.cross_sections.len(), o.cross_sections.len(), "{}", o.name);
            for (x, y) in b.cross_sections.iter().zip(&o.cross_sections) {
                assert_eq!(x.surfaces.len(), y.surfaces.len(), "{} sta {}", o.name, y.sta);
                for (s, t) in x.surfaces.iter().zip(&y.surfaces) {
                    assert!(s.points.iter().zip(&t.points).all(|(u, v)| (u[0] - v[0]).abs() < 1e-6 && (u[1] - v[1]).abs() < 1e-6));
                }
            }
        }
        eprintln!(
            "sample: {} points, {} parcels, {} alignments, {} profiles, {} sections, {} entities",
            back.points.len(),
            back.parcels.len(),
            back.alignments.len(),
            back.alignments.iter().map(|a| a.profiles.len()).sum::<usize>(),
            back.alignments.iter().map(|a| a.cross_sections.len()).sum::<usize>(),
            host.doc.entities().count()
        );
    }

    /// LS_RW5 reduces a raw file into labelled Land Survey points and reports
    /// each setup's QC; `preview` draws nothing.
    #[test]
    fn rw5_import_draws_points_and_reports_setups() {
        let _lock = finish_lock();
        const RAW: &str = "\
JB,NMDEMO,DT10-23-2010,TM23:14:07
MO,AD0,UN1,SF1.000000,EC0,EO0.0,AU0
LS,HI1.651,HR0.107
NEZ,OP27,200.000,200.000,50.000
OC,OP27,N 200.0000,E 200.0000,EL50.0000,--TH CN
BK,OP27,BP99,BS180.00000,BC0.00000
SS,OP27,FP33,AR202.41320,ZE90.11050,SD45.2564,--TH CN
SS,OP27,FP40,AR90.00000,ZE90.00000,SD10.0000,--OIP LOT 28
LS,HI1.655,HR0.107
OC,OP33,N 241.7529,E 217.4590,EL51.3981,--TH CN
BK,OP33,BP27,BS202.41320,BC0.00000
BR,OP33,BP27,AR0.00000,ZE93.43130,SD45.3524
SS,OP33,FP27,AR0.00000,ZE93.43130,SD45.3524,--CHK 27
";
        let path = std::env::temp_dir().join(format!("ls_rw5_{}.raw", std::process::id()));
        std::fs::write(&path, RAW).expect("write raw");

        let mut host = TestHost::new();
        import_raw(&mut host, &format!("LS_RW5 {} preview", path.display()));
        assert_eq!(host.doc.entities().count(), 0);
        assert!(host.log.iter().any(|l| l.contains("3 point(s) from 2 setup(s)")), "{:?}", host.log);

        let mut host = TestHost::new();
        import_raw(&mut host, &format!("LS_RAW {}", path.display()));
        let _ = std::fs::remove_file(&path);
        let points: Vec<_> = host
            .doc
            .entities()
            .filter_map(|e| match e {
                EntityType::Point(p) => Some((named_tag(e, XDATA_POINT).unwrap().0, p.location, e.common().layer.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(points.len(), 3);
        let p33 = points.iter().find(|p| p.0 == "33").unwrap();
        assert!((p33.1.y - 241.7529).abs() < 5e-5 && (p33.1.x - 217.4590).abs() < 5e-5);
        assert_eq!(p33.2, "LS-PT-TH");
        assert!(points.iter().any(|p| p.0 == "40" && p.2 == "LS-PT-OIP"));
        // QC: FieldGenius' stored station agrees, the BS check and the check
        // shot back to 27 are reported.
        assert!(host.log.iter().any(|l| l.contains("setup 33 -> BS 27") && l.contains("stored vs ours dN +0.0000")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l.contains("BS check dHD +0.0007")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l.contains("repeat of 27")), "{:?}", host.log);
    }

    #[test]
    fn peel_keywords_keeps_spaced_paths() {
        let (p, k) = peel_keywords("C:/My Data/a b.xml Points preview", &["points", "preview"]);
        assert_eq!(p, "C:/My Data/a b.xml");
        assert_eq!(k, vec!["preview".to_string(), "points".to_string()]);
        assert_eq!(peel_keywords("\"x y.xml\"", &["points"]).0, "x y.xml");
    }

    #[test]
    fn utc_now_formats() {
        let (d, t) = utc_now();
        assert_eq!((d.len(), &d[4..5], &d[7..8]), (10, "-", "-"));
        assert_eq!((t.len(), &t[2..3]), (8, ":"));
        assert!(d.as_str() >= "2026-01-01");
    }

    /// LS_INVERSE draw labels with the current MicroSurvey styles, and
    /// LS_LABELSTYLE LOAD switches them to a job's config.json styles. One
    /// test, because the label styles live in process-global plugin state.
    #[test]
    fn inverse_draw_uses_msannotate_label_styles() {
        fn labels(host: &TestHost) -> Vec<(String, String, Color, f64)> {
            host.doc
                .entities()
                .filter_map(|e| match e {
                    EntityType::Text(t) => Some((
                        t.value.clone(),
                        e.common().layer.clone(),
                        e.common().color,
                        t.height,
                    )),
                    _ => None,
                })
                .collect()
        }

        let mut host = TestHost::new();
        label_style_cmd(&mut host, "LS_LABELSTYLE RESET");
        // 36 m due east.
        inverse(&mut host, "LS_INVERSE 1000 2000 1000 2036 draw");
        let got = labels(&host);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].0, "N90\u{b0}00'00\"E");
        assert_eq!((got[0].1.as_str(), got[0].2), ("BEARING1", Color::from_index(1)));
        assert_eq!(got[1].0, "36.00");
        assert_eq!((got[1].1.as_str(), got[1].2), ("DISTANCE1", Color::from_index(3)));

        let job = std::env::temp_dir().join(format!("ls_msj_{}", std::process::id()));
        std::fs::create_dir_all(&job).expect("create job dir");
        std::fs::write(
            job.join("config.json"),
            r#"{"bearingstyleindex":1,
                "bearingstyles":[{"name":"BEARING1"},
                  {"name":"BEARING2","layername":"BRG","color":2,"leroy":80,"quadrantspacing":1}],
                "distancestyleindex":0,
                "distancestyles":[{"name":"DISTANCE1","decimalplaces":3,"layername":"DST"}]}"#,
        )
        .expect("write config.json");

        let mut host = TestHost::new();
        label_style_cmd(&mut host, &format!("LS_LABELSTYLE LOAD {}", job.display()));
        label_style_cmd(&mut host, "LS_LABELSTYLE SCALE 500");
        inverse(&mut host, "LS_INVERSE 0 0 20 -0.6 draw");
        label_style_cmd(&mut host, "LS_LABELSTYLE RESET");
        let _ = std::fs::remove_dir_all(&job);

        let got = labels(&host);
        // quadrantspacing 1, plus MSCAD's space-padding of 1-digit degrees.
        assert_eq!(got[0].0, "N  1\u{b0}43'06\" W");
        assert_eq!((got[0].1.as_str(), got[0].2), ("BRG", Color::from_index(2)));
        assert!((got[0].3 - 1.016).abs() < 1e-9, "leroy 80 at 1:500 = 1.016 m");
        assert_eq!(got[1].0, "20.009");
        assert_eq!(got[1].1, "DST");
        assert!((got[1].3 - 0.762).abs() < 1e-9, "leroy 60 at 1:500 = 0.762 m");
    }

    /// LS_IMPORTPLAN with plat2json `--vectorize trace` output: the chain
    /// imports as one closed LWPolyline, the flattened duplicate `lines` are
    /// skipped, and independent lines / texts still import.
    #[test]
    fn import_plan_polylines_become_lwpolylines_and_dedupe_lines() {
        // A closed triangle chain, its three flattened duplicates (one
        // reversed, as Hough/tracing may emit), one unrelated line, one text.
        let json = r#"{
            "lines": [
                [0.0, 0.0, 10.5, 0.0, "PROPERTY_LINE"],
                [10.5, 0.0, 10.5, 7.25, "PROPERTY_LINE"],
                [0.0, 0.0, 10.5, 7.25, "PROPERTY_LINE"],
                [100.0, 100.0, 200.0, 200.0, "EASEMENT"]
            ],
            "arcs": [],
            "circles": [],
            "texts": [[5.0, 5.0, "N88%%d16'E", "BEARING"]],
            "polylines": [
                [[0.0, 0.0], [10.5, 0.0], [10.5, 7.25], [0.0, 0.0], "PROPERTY_LINE"]
            ]
        }"#;
        let path = std::env::temp_dir().join(format!("ls_plan_{}.json", std::process::id()));
        std::fs::write(&path, json).expect("write plan json");

        let mut host = TestHost::new();
        import_plan(&mut host, &format!("LS_IMPORTPLAN {}", path.display()));
        let _ = std::fs::remove_file(&path);

        let mut polylines = 0;
        let mut lines = 0;
        let mut texts = 0;
        for e in host.doc.entities() {
            match e {
                EntityType::LwPolyline(pl) => {
                    polylines += 1;
                    assert!(pl.is_closed, "ring chain must import closed");
                    assert_eq!(pl.vertices.len(), 3, "closing vertex must be dropped");
                    assert_eq!(pl.common.layer, "PROPERTY_LINE");
                }
                EntityType::Line(l) => {
                    lines += 1;
                    assert_eq!(l.common.layer, "EASEMENT", "only the non-duplicate line");
                }
                EntityType::Text(_) => texts += 1,
                other => panic!("unexpected entity: {other:?}"),
            }
        }
        assert_eq!((polylines, lines, texts), (1, 1, 1));

        let last = host.log.last().expect("report line");
        assert!(last.contains("3 entities"), "report: {last}");
        assert!(last.contains("3 element(s) already covered"), "report: {last}");
    }

    /// LS_IMPORTPLAN with the VERBATIM output of plat2json's fit_arcs.py for a
    /// synthetic plat (one straight 3-vertex chain + one 40 m arc, 10°→80°):
    /// both chains import as LWPolylines — the arc chain with its bulge — and
    /// every flattened duplicate (`lines` and the `arcs` entry) is skipped.
    /// This is the cross-repo interchange contract, pinned end to end.
    #[test]
    fn import_plan_fit_arcs_output_roundtrip() {
        let json = r#"{"lines": [[0.0, 0.0, 30.0, 0.0, "PROPERTY_LINE"], [30.0, 0.0, 30.0, 20.0, "PROPERTY_LINE"]], "arcs": [[100.0, 50.0, 40.0, 10.0, 80.0, "PROPERTY_LINE"]], "circles": [], "texts": [], "polylines": [[[0.0, 0.0], [30.0, 0.0], [30.0, 20.0], "PROPERTY_LINE"], [[139.3923, 56.9459, 0.315299], [106.9459, 89.3923], "PROPERTY_LINE"]]}"#;
        let path = std::env::temp_dir().join(format!("ls_arcs_{}.json", std::process::id()));
        std::fs::write(&path, json).expect("write plan json");

        let mut host = TestHost::new();
        import_plan(&mut host, &format!("LS_IMPORTPLAN {}", path.display()));
        let _ = std::fs::remove_file(&path);

        let mut chains = Vec::new();
        for e in host.doc.entities() {
            match e {
                EntityType::LwPolyline(pl) => chains.push(pl),
                other => panic!("everything should dedupe into polylines, got {other:?}"),
            }
        }
        assert_eq!(chains.len(), 2);
        let straight = chains.iter().find(|p| p.vertices.len() == 3).expect("straight chain");
        assert!(straight.vertices.iter().all(|v| v.bulge == 0.0));
        let arc = chains.iter().find(|p| p.vertices.len() == 2).expect("arc chain");
        assert_eq!(arc.vertices[0].bulge, 0.315299, "bulge = tan(70°/4)");
        assert_eq!(arc.vertices[1].bulge, 0.0);

        let last = host.log.last().expect("report line");
        assert!(last.contains("2 entities"), "report: {last}");
        assert!(
            last.contains("3 element(s) already covered"),
            "2 lines + 1 arc deduped: {last}"
        );
    }

    /// LS_IMPORTPLAN with the VERBATIM output of plat2json's cogo_assemble.py
    /// (plan-JSON `plan2/assoc-v1`) for a synthetic 4-course diamond plat that
    /// closes exactly: the `lines` block imports as Line entities on its layer,
    /// and the assoc-only keys (courses/rings/report/…) are ignored. Pins the
    /// back-compat path the emitter's docstring promises — its `lines` entries
    /// MUST carry the layer string or the whole file is rejected (the 0.4.4-era
    /// regression this guards against).
    #[test]
    fn import_plan_cogo_assemble_output_roundtrip() {
        let json = r#"{
 "schema": "plan2/assoc-v1",
 "unit": "ft",
 "source": {
  "key": "synth_assoc_key.json",
  "reads": "synth_assoc_reads.json",
  "pdf": "synthetic_diamond.pdf",
  "page": 1
 },
 "rotation_deg": 0.0,
 "rotation_inliers": "4/4",
 "scale_unit_per_pt": 0.499995,
 "scale_samples": 4,
 "courses": [
  {
   "seg": 0,
   "px": [
    300.0,
    500.0,
    500.0,
    300.0
   ],
   "flags": [],
   "bearing": "N 45°00'00\" E",
   "azimuth": 45.0,
   "sense": -1,
   "distance": 141.42,
   "distance_raw": "141.42'"
  },
  {
   "seg": 1,
   "px": [
    500.0,
    300.0,
    300.0,
    100.0
   ],
   "flags": [],
   "bearing": "N 45°00'00\" W",
   "azimuth": 315.0,
   "sense": -1,
   "distance": 141.42,
   "distance_raw": "141.42'"
  },
  {
   "seg": 2,
   "px": [
    300.0,
    100.0,
    100.0,
    300.0
   ],
   "flags": [],
   "bearing": "S 45°00'00\" W",
   "azimuth": 225.0,
   "sense": -1,
   "distance": 141.42,
   "distance_raw": "141.42'"
  },
  {
   "seg": 3,
   "px": [
    100.0,
    300.0,
    300.0,
    500.0
   ],
   "flags": [],
   "bearing": "S 45°00'00\" E",
   "azimuth": 135.0,
   "sense": -1,
   "distance": 141.42,
   "distance_raw": "141.42'"
  }
 ],
 "rings": [
  {
   "segs": [
    0,
    3,
    2,
    1
   ],
   "legs": 4,
   "perimeter": 565.68,
   "misclosure": 0.0,
   "theta_ring": 0.0,
   "precision": "exact"
  }
 ],
 "links": [],
 "lines": [
  [
   300.0,
   500.0,
   500.0,
   300.0,
   "PROPERTY_LINE"
  ],
  [
   500.0,
   300.0,
   300.0,
   100.0,
   "PROPERTY_LINE"
  ],
  [
   300.0,
   100.0,
   100.0,
   300.0,
   "PROPERTY_LINE"
  ],
  [
   100.0,
   300.0,
   300.0,
   500.0,
   "PROPERTY_LINE"
  ]
 ],
 "report": {
  "segments": 4,
  "edges": 4,
  "faces": 1,
  "faces_fully_coursed": 1,
  "courses": 4,
  "courses_clean": 4,
  "courses_flagged": 0,
  "rings_closed": 1,
  "rings_beyond_tolerance": 0,
  "links_evaluated": 0,
  "links_not_evaluable": 0,
  "links_beyond_tolerance": 0,
  "needs_human": false
 }
}"#;
        let path = std::env::temp_dir().join(format!("ls_assoc_{}.json", std::process::id()));
        std::fs::write(&path, json).expect("write plan json");

        let mut host = TestHost::new();
        import_plan(&mut host, &format!("LS_IMPORTPLAN {}", path.display()));
        let _ = std::fs::remove_file(&path);

        let mut lines = Vec::new();
        for e in host.doc.entities() {
            match e {
                EntityType::Line(l) => {
                    assert_eq!(l.common.layer, "PROPERTY_LINE");
                    lines.push(l);
                }
                other => panic!("assoc plans carry only lines, got {other:?}"),
            }
        }
        assert_eq!(lines.len(), 4, "one Line per planarized edge");

        let last = host.log.last().expect("report line");
        assert!(last.contains("4 entities on 1 layer(s)"), "report: {last}");
    }

    /// An `arcs` entry that does NOT match any bulged chain segment still
    /// imports as a standalone Arc entity (e.g. curve-table arcs from
    /// arc_refine.py alongside traced chains).
    #[test]
    fn import_plan_standalone_arc_still_imports() {
        let json = r#"{
            "arcs": [[500.0, 500.0, 25.0, 0.0, 45.0, "CURVE"]],
            "polylines": [[[139.3923, 56.9459, 0.315299], [106.9459, 89.3923], "PROPERTY_LINE"]]
        }"#;
        let path = std::env::temp_dir().join(format!("ls_arc2_{}.json", std::process::id()));
        std::fs::write(&path, json).expect("write plan json");

        let mut host = TestHost::new();
        import_plan(&mut host, &format!("LS_IMPORTPLAN {}", path.display()));
        let _ = std::fs::remove_file(&path);

        let mut arcs = 0;
        let mut polylines = 0;
        for e in host.doc.entities() {
            match e {
                EntityType::Arc(a) => {
                    arcs += 1;
                    assert_eq!(a.common.layer, "CURVE");
                }
                EntityType::LwPolyline(_) => polylines += 1,
                other => panic!("unexpected entity: {other:?}"),
            }
        }
        assert_eq!((polylines, arcs), (1, 1));
    }

    /// Stock acadrust (e88a9a6+, OCS #249): `ExtendedData::records` survive a
    /// DWG write/read with NO plugin-side codec. Regression guard for the fix
    /// that let us delete the old `xdata_persist` module.
    ///
    /// Layer half mirrors the fixed host contract: since OCS #252 (v0.7.4,
    /// `Scene::ensure_layer`) the host auto-registers a novel entity layer
    /// with a real handle on `add_entity`/`update_entity`. A bare CadDocument
    /// has no host, so the test registers it the same way, then asserts the
    /// registered layer survives the round-trip.
    #[test]
    fn stock_records_and_registered_layer_roundtrip() {
        let mut doc = Document::default();
        register_ls_app_ids(&mut doc);
        let mut pt = EntityType::Point(CadPoint::at(Vector3::new(5000.0, 4000.0, 101.5)));
        pt.common_mut().layer = "LS-PT-IP".to_string();
        let mut rec = ExtendedDataRecord::new(XDATA_POINT);
        rec.add_value(XDataValue::String("101".into()));
        rec.add_value(XDataValue::String("IRON PIN".into()));
        pt.common_mut().extended_data.add_record(rec);
        // What the host's ensure_layer does since #252: table entry + real handle.
        let mut layer = codec::tables::layer::Layer::new("LS-PT-IP");
        layer.handle = doc.allocate_handle();
        let _ = doc.layers.add(layer);
        let h = doc.add_entity(pt).expect("add point");

        let bytes = DwgWriter::write_to_vec(&doc).expect("dwg write");
        let rt = DwgReader::from_stream(Cursor::new(bytes))
            .read()
            .expect("dwg read");
        let ent = rt.get_entity(h).expect("point entity");
        let got: Vec<String> = ent
            .common()
            .extended_data
            .get_record(XDATA_POINT)
            .expect("LANDSURVEY_POINT record lost — OCS #249 regressed?")
            .values
            .iter()
            .filter_map(|v| match v {
                XDataValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(got, vec!["101".to_string(), "IRON PIN".to_string()]);
        assert_eq!(
            ent.common().layer,
            "LS-PT-IP",
            "registered layer lost on round-trip — OCS #252/#67 regressed?"
        );
        assert!(rt.layers.contains("LS-PT-IP"), "layer table entry lost");
    }

    /// A small non-cocircular TIN: unit square footprint with a lifted corner
    /// plus an interior point, so the Delaunay result is unambiguous.
    fn sample_surface() -> Surface {
        let nodes = [
            [0.0, 0.0, 5.0],
            [10.0, 0.0, 5.0],
            [0.0, 10.0, 5.0],
            [10.0, 10.0, 8.0],
            [4.0, 3.0, 6.0],
        ];
        Surface::from_points(&nodes)
    }

    fn tag(ent: &mut EntityType, name: &str, kind: &str) {
        let mut rec = ExtendedDataRecord::new(XDATA_SURFACE);
        rec.add_value(XDataValue::String(name.to_string()));
        rec.add_value(XDataValue::String(kind.to_string()));
        ent.common_mut().extended_data.add_record(rec);
    }

    fn doc_with_tagged_mesh(name: &str) -> Document {
        let mut doc = Document::default();
        let mut ent = EntityType::Mesh(mesh_from_surface(&sample_surface()));
        ent.common_mut().layer = format!("LS-TIN-{name}");
        tag(&mut ent, name, "TIN");
        doc.add_entity(ent).expect("add mesh");
        doc
    }


    #[test]
    fn contour_replacement_targets_only_own_surface() {
        let mut doc = codec::Document::default();
        for (name, kind, layer) in [
            ("EG", "CONTOUR", "LS-CONTOUR-MIN"),
            ("eg", "CONTOUR", "LS-CONTOUR-MAJ"),
            ("FG", "CONTOUR", "LS-CONTOUR-MIN"),
            ("EG", "TIN", "LS-TIN"),
        ] {
            let mut ent = EntityType::Polyline3D(Polyline3D::from_points(vec![
                Vector3::new(0., 0., 1.),
                Vector3::new(1., 0., 1.),
            ]));
            ent.common_mut().layer = layer.to_string();
            tag(&mut ent, name, kind);
            doc.add_entity(ent).expect("add test polyline");
        }
        let owned = contour_handles_for_surface(&doc, "EG");
        assert_eq!(owned.len(), 2);
        assert_eq!(contour_handles_for_surface(&doc, "FG").len(), 1);
        assert!(contour_handles_for_surface(&doc, "MISSING").is_empty());
    }


    #[test]
    fn contours_dispatch_rerun_replaces_not_duplicates() {
        let mut host = TestHost::new();
        host.doc = doc_with_tagged_mesh("EG");
        for (name, color) in [
            ("LS-CONTOUR-MAJ", Color::from_index(2)),
            ("LS-CONTOUR-MIN", Color::from_index(3)),
        ] {
            let mut layer = codec::tables::Layer::new(name);
            layer.color = color;
            layer.set_handle(host.doc.allocate_handle());
            host.doc.layers.add(layer).unwrap();
        }
        assert!(handle(&mut host, "LS_CONTOURS EG 0.5 5"));
        let first = contour_handles_for_surface(host.document(), "EG");
        assert!(!first.is_empty(), "command should generate contours");
        let count = first.len();
        assert!(host.doc.entities().any(|e| matches!(e, EntityType::Polyline3D(_))
            && matches!(surface_tag(e), Some(("EG", "CONTOUR")))));
        assert!(handle(&mut host, "LS_CONTOURS eg 0.5 5"));
        let after = contour_handles_for_surface(host.document(), "EG");
        assert_eq!(after.len(), count, "rerun must replace, not duplicate");
        assert!(first.iter().all(|h| !after.contains(h)), "old handles should be retired");
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MAJ").unwrap().color, Color::from_index(2));
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MIN").unwrap().color, Color::from_index(3));
    }

    #[test]
    fn contour_colors_create_missing_layers() {
        let mut host = TestHost::new();
        host.scripted = true;
        assert!(set_contour_layer_colors(&mut host, 1, 5));
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MAJ").unwrap().color, Color::from_index(1));
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MIN").unwrap().color, Color::from_index(5));
    }

    #[test]
    fn contour_colors_preserve_existing_layer_properties() {
        let mut host = TestHost::new();
        for name in ["LS-CONTOUR-MAJ", "LS-CONTOUR-MIN"] {
            let mut layer = codec::tables::Layer::new(name);
            layer.color = Color::from_index(7);
            layer.line_type = "DASHED".into();
            layer.flags.locked = true;
            layer.set_handle(host.doc.allocate_handle());
            host.doc.layers.add(layer).unwrap();
        }
        assert!(set_contour_layer_colors(&mut host, 2, 3));
        for (name, color) in [("LS-CONTOUR-MAJ", 2), ("LS-CONTOUR-MIN", 3)] {
            let layer = host.doc.layers.get(name).unwrap();
            assert_eq!(layer.color, Color::from_index(color));
            assert_eq!(layer.line_type, "DASHED");
            assert!(layer.flags.locked);
        }
    }

    #[test]
    fn contour_colors_restore_first_layer_when_second_fails() {
        let mut host = TestHost::new();
        host.scripted = true;
        let mut major = codec::tables::Layer::new("LS-CONTOUR-MAJ");
        major.color = Color::from_index(7);
        major.set_handle(host.doc.allocate_handle());
        host.doc.layers.add(major).unwrap();
        host.blocked_add_layer = Some("LS-CONTOUR-MIN".into());
        assert!(!set_contour_layer_colors(&mut host, 1, 5));
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MAJ").unwrap().color, Color::from_index(7));
        assert!(!host.doc.layers.contains("LS-CONTOUR-MIN"));

        host.doc.layers.remove("LS-CONTOUR-MAJ").unwrap();
        host.blocked_add_layer = None;
        host.blocked_modify_layer = Some("LS-CONTOUR-MIN".into());
        let mut minor = codec::tables::Layer::new("LS-CONTOUR-MIN");
        minor.set_handle(host.doc.allocate_handle());
        host.doc.layers.add(minor).unwrap();
        assert!(!set_contour_layer_colors(&mut host, 1, 5));
        assert!(!host.doc.layers.contains("LS-CONTOUR-MAJ"));
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MIN").unwrap().color, Color::from_index(7));
    }

    #[test]
    fn contour_wizard_colors_layers_independently_and_roundtrip_in_dwg() {
        use ocs_plugin_api::dialog::{DialogResponse, DialogValue};
        use ocs_plugin_api::host::CommandStep;

        let mut host = TestHost::new();
        host.scripted = true;
        host.doc = doc_with_tagged_mesh("EG");
        for name in ["LS-CONTOUR-MAJ", "LS-CONTOUR-MIN"] {
            let mut layer = codec::tables::Layer::new(name);
            layer.color = Color::from_index(7);
            layer.line_type = "DASHED".into();
            layer.set_handle(host.doc.allocate_handle());
            host.doc.layers.add(layer).unwrap();
        }

        assert!(handle(&mut host, "LS_CONTOURS"));
        let mut interactive = host.interactive.take().expect("wizard registered");
        let dialog = interactive.modal_dialog().expect("wizard dialog");
        let surface_index = dialog
            .rows
            .iter()
            .flat_map(|row| &row.controls)
            .find_map(|control| match control {
                ocs_plugin_api::dialog::DialogControl::Choice { id, options, .. }
                    if id == "surface" => options.iter().position(|name| name == "EG"),
                _ => None,
            })
            .expect("surface selector contains EG");
        let options = crate::contour_dialog::ACI_PALETTE;
        let labels: Vec<String> = options
            .iter()
            .map(|(aci, name)| {
                let (r, g, b) = Color::from_index(*aci).rgb().unwrap();
                format!("ACI {aci} — {name} #{r:02X}{g:02X}{b:02X}")
            })
            .collect();
        let response = DialogResponse::Submitted(std::collections::HashMap::from([
            (
                "surface".into(),
                DialogValue::Choice {
                    index: surface_index,
                    text: "EG".into(),
                },
            ),
            ("minor_interval".into(), DialogValue::Text("0.5".into())),
            ("major_every".into(), DialogValue::Text("5".into())),
            (
                "major_color".into(),
                DialogValue::Choice {
                    index: 0,
                    text: labels[0].clone(),
                },
            ),
            (
                "minor_color".into(),
                DialogValue::Choice {
                    index: 4,
                    text: labels[4].clone(),
                },
            ),
        ]));
        let step = interactive.on_dialog_response(response.clone());
        let CommandStep::Dispatch(internal) = step else {
            panic!("valid wizard response should dispatch: {step:?}; {:?}", interactive.modal_dialog());
        };
        assert!(interactive.modal_dialog().is_none(), "modal must not reopen");
        drop(interactive);
        assert!(handle(&mut host, &internal));

        assert_eq!(host.doc.layers.get("LS-CONTOUR-MAJ").unwrap().color, Color::from_index(1));
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MIN").unwrap().color, Color::from_index(5));
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MAJ").unwrap().line_type, "DASHED");
        assert_eq!(host.doc.layers.get("LS-CONTOUR-MIN").unwrap().line_type, "DASHED");
        let contours: Vec<_> = host
            .doc
            .entities()
            .filter(|entity| surface_tag(entity) == Some(("EG", "CONTOUR")))
            .collect();
        assert!(!contours.is_empty());
        assert!(contours.iter().all(|entity| entity.common().color == Color::ByLayer));

        let first_count = contours.len();
        assert!(handle(&mut host, "LS_CONTOURS"));
        let mut interactive = host.interactive.take().expect("wizard registered for rerun");
        let CommandStep::Dispatch(internal) = interactive.on_dialog_response(response) else {
            panic!("valid rerun response should dispatch");
        };
        assert!(interactive.modal_dialog().is_none());
        drop(interactive);
        assert!(handle(&mut host, &internal));
        let after_rerun = contour_handles_for_surface(host.document(), "EG");
        assert_eq!(after_rerun.len(), first_count, "wizard regeneration must not duplicate curves");

        register_ls_app_ids(&mut host.doc);
        let bytes = DwgWriter::write_to_vec(&host.doc).expect("save wizard colors");
        let reopened = DwgReader::from_stream(Cursor::new(bytes))
            .read()
            .expect("reopen wizard colors");
        assert_eq!(reopened.layers.get("LS-CONTOUR-MAJ").unwrap().color, Color::from_index(1));
        assert_eq!(reopened.layers.get("LS-CONTOUR-MIN").unwrap().color, Color::from_index(5));
        let dxf_bytes = codec::DxfWriter::new(&host.doc)
            .write_to_vec()
            .expect("save wizard colors to DXF");
        let reopened_dxf = codec::DxfReader::from_reader(Cursor::new(dxf_bytes))
            .expect("open wizard DXF")
            .read()
            .expect("reopen wizard colors from DXF");
        assert_eq!(
            reopened_dxf.layers.get("LS-CONTOUR-MAJ").unwrap().color,
            Color::from_index(1)
        );
        assert_eq!(
            reopened_dxf.layers.get("LS-CONTOUR-MIN").unwrap().color,
            Color::from_index(5)
        );
    }

    #[test]
    fn cancelling_contour_wizard_does_not_change_layers_or_entities() {
        use ocs_plugin_api::dialog::DialogResponse;
        use ocs_plugin_api::host::CommandStep;

        let mut host = TestHost::new();
        host.doc = doc_with_tagged_mesh("EG");
        let layers_before: Vec<_> = host
            .doc
            .layers
            .iter()
            .map(|layer| (layer.name.clone(), layer.color))
            .collect();
        let entities_before = host.doc.entities().count();
        assert!(handle(&mut host, "LS_CONTOURS"));
        let mut interactive = host.interactive.take().expect("wizard registered");
        assert!(matches!(
            interactive.on_dialog_response(DialogResponse::Cancelled),
            CommandStep::Cancel
        ));
        assert_eq!(host.doc.entities().count(), entities_before);
        let layers_after: Vec<_> = host
            .doc
            .layers
            .iter()
            .map(|layer| (layer.name.clone(), layer.color))
            .collect();
        assert_eq!(layers_after, layers_before);
    }

    #[test]
    fn contours_failed_insertion_preserves_existing_curves() {
        let mut host = TestHost::new();
        host.doc = doc_with_tagged_mesh("EG");
        draw_contours(&mut host, "LS_CONTOURS EG 0.5 5");
        let first = contour_handles_for_surface(host.document(), "EG");
        assert!(!first.is_empty());
        host.bulk_limit = Some(host.bulk_adds);
        draw_contours(&mut host, "LS_CONTOURS EG 1 5");
        let after = contour_handles_for_surface(host.document(), "EG");
        assert_eq!(after, first, "failed insertion must not delete old contours");
        assert!(host.log.iter().any(|m| m.contains("incomplete insertion")));
    }


    #[test]
    fn contours_partially_accepted_batch_rolls_back_new_handles() {
        let mut host = TestHost::new();
        host.doc = doc_with_tagged_mesh("EG");
        draw_contours(&mut host, "LS_CONTOURS EG 0.5 5");
        let old = contour_handles_for_surface(host.document(), "EG");
        assert!(old.len() > 1, "fixture must generate multiple contours");
        host.bulk_partial_once = Some(1);
        draw_contours(&mut host, "LS_CONTOURS EG 0.5 5");
        assert_eq!(
            contour_handles_for_surface(host.document(), "EG"), old,
            "partial insertion must not leave new curves or remove old ones"
        );
        assert!(host.log.iter().any(|line|
            line.contains("incomplete insertion") && line.contains("rolled back 1/1")
        ), "missing rollback report: {:?}", host.log);
    }

    #[test]
    fn contours_rerun_does_not_delete_other_surface() {
        let mut host = TestHost::new();
        host.doc = doc_with_tagged_mesh("EG");
        let mut other = EntityType::Polyline3D(Polyline3D::from_points(vec![
            Vector3::new(0., 0., 2.),
            Vector3::new(2., 0., 2.),
        ]));
        tag(&mut other, "FG", "CONTOUR");
        let other_handle = host.doc.add_entity(other).expect("add FG");
        draw_contours(&mut host, "LS_CONTOURS EG 0.5 5");
        draw_contours(&mut host, "LS_CONTOURS EG 1 5");
        assert_eq!(contour_handles_for_surface(host.document(), "FG"), vec![other_handle]);
    }



    #[test]
    fn contours_old_entity_removal_failure_is_reported_and_preserves_other_surfaces() {
        let mut host = TestHost::new();
        host.doc = doc_with_tagged_mesh("EG");
        draw_contours(&mut host, "LS_CONTOURS EG 0.5 5");
        let old = contour_handles_for_surface(host.document(), "EG");
        assert!(!old.is_empty());
        let mut unrelated = EntityType::Polyline3D(Polyline3D::from_points(vec![
            Vector3::new(0., 0., 2.), Vector3::new(2., 0., 2.),
        ]));
        tag(&mut unrelated, "FG", "CONTOUR");
        let unrelated_handle = host.doc.add_entity(unrelated).expect("add unrelated");
        host.blocked_remove = Some(old[0]);
        draw_contours(&mut host, "LS_CONTOURS EG 1 5");
        assert!(host.log.iter().any(|m| m.contains("removed only") && m.contains("Review duplicates")),
            "missing explicit failure report: {:?}", host.log);
        assert!(host.doc.get_entity(old[0]).is_some(), "failed removal should not erase old curve");
        assert_eq!(contour_handles_for_surface(host.document(), "FG"), vec![unrelated_handle]);
    }


    #[test]
    fn contours_negative_elevations_use_integer_major_indices() {
        let mut host = TestHost::new();
        let surface = Surface {
            nodes: vec![
                [0., 0., -2.], [10., 0., 2.], [0., 10., 2.],
            ],
            triangles: vec![[0, 1, 2]],
        };
        let mut mesh = EntityType::Mesh(mesh_from_surface(&surface));
        tag(&mut mesh, "NEG", "TIN");
        host.doc.add_entity(mesh).expect("negative TIN");
        draw_contours(&mut host, "LS_CONTOURS NEG 1 2");
        let contour_layers: Vec<(f64, String)> = host.doc.entities()
            .filter_map(|e| {
                let EntityType::Polyline3D(pl) = e else { return None; };
                if !matches!(surface_tag(e), Some(("NEG", "CONTOUR"))) {
                    return None;
                }
                Some((pl.vertices.first()?.position.z, e.common().layer.clone()))
            })
            .collect();
        assert!(contour_layers.iter().any(|(z, l)| *z == -1. && l == "LS-CONTOUR-MIN"));
        assert!(contour_layers.iter().any(|(z, l)| *z == 0. && l == "LS-CONTOUR-MAJ"));
        assert!(contour_layers.iter().any(|(z, l)| *z == 1. && l == "LS-CONTOUR-MIN"));
        assert!(contour_layers.iter().all(|(z, layer)|
            ((*z as i64).rem_euclid(2) == 0)
                == (layer == "LS-CONTOUR-MAJ")
        ));
    }

    #[test]
    fn contours_survive_dwg_roundtrip_with_layers_elevations_and_xdata() {
        let mut host = TestHost::new();
        host.doc = doc_with_tagged_mesh("EG");
        draw_contours(&mut host, "LS_CONTOURS EG 0.5 5");
        let before: Vec<_> = host.doc.entities().filter_map(|e| {
            let EntityType::Polyline3D(pl) = e else { return None; };
            let Some(("EG", "CONTOUR")) = surface_tag(e) else { return None; };
            Some((e.common().layer.clone(), pl.flags.closed,
                pl.vertices.iter().map(|v| [
                    v.position.x.to_bits(),
                    v.position.y.to_bits(),
                    v.position.z.to_bits(),
                ]).collect::<Vec<_>>()))
        }).collect();
        assert!(!before.is_empty(), "fixture must generate contours");
        assert!(before.iter().all(|(layer, _, _)| {
            layer == "LS-CONTOUR-MAJ" || layer == "LS-CONTOUR-MIN"
        }));
        register_ls_app_ids(&mut host.doc);
        let bytes = DwgWriter::write_to_vec(&host.doc).expect("save contours DWG");
        let reopened = DwgReader::from_stream(Cursor::new(bytes))
            .read().expect("reopen contours DWG");
        let after: Vec<_> = reopened.entities().filter_map(|e| {
            let EntityType::Polyline3D(pl) = e else { return None; };
            let Some(("EG", "CONTOUR")) = surface_tag(e) else { return None; };
            Some((e.common().layer.clone(), pl.flags.closed,
                pl.vertices.iter().map(|v| [
                    v.position.x.to_bits(),
                    v.position.y.to_bits(),
                    v.position.z.to_bits(),
                ]).collect::<Vec<_>>()))
        }).collect();
        assert_eq!(after.len(), before.len(), "contours or XDATA lost in DWG");
        let mut before_sorted = before;
        let mut after_sorted = after;
        before_sorted.sort();
        after_sorted.sort();
        assert_eq!(after_sorted, before_sorted, "contour layers/XYZ/closure changed after DWG round-trip");
        assert!(reopened.layers.contains("LS-CONTOUR-MAJ")
            || reopened.layers.contains("LS-CONTOUR-MIN"));
    }

    #[test]
    fn mesh_surface_roundtrip_is_exact() {
        let surf = sample_surface();
        let back = surface_from_mesh(&mesh_from_surface(&surf));
        assert_eq!(back.nodes, surf.nodes);
        assert_eq!(back.triangles, surf.triangles);
    }

    #[test]
    fn rebuilds_surface_from_tagged_mesh_case_insensitive() {
        let doc = doc_with_tagged_mesh("EG");
        let (name, surf) = find_surface_in_document(&doc, "eg").expect("found");
        assert_eq!(name, "EG");
        assert_eq!(surf.nodes, sample_surface().nodes);
        assert_eq!(surf.triangles, sample_surface().triangles);
        assert!(find_surface_in_document(&doc, "OTHER").is_none());
    }

    #[test]
    fn rebuilds_surface_from_tagged_tin_edge_lines() {
        // Draw the sample surface the way LS_SURFACE / draw_tin does: one
        // tagged Line per unique TIN edge.
        let surf = sample_surface();
        let mut doc = Document::default();
        for e in surf.edges() {
            let a = surf.nodes[e[0]];
            let b = surf.nodes[e[1]];
            let mut ent = EntityType::Line(Line::from_points(
                Vector3::new(a[0], a[1], a[2]),
                Vector3::new(b[0], b[1], b[2]),
            ));
            tag(&mut ent, "TOPO1", "TIN");
            doc.add_entity(ent).expect("add line");
        }
        let (name, back) = find_surface_in_document(&doc, "topo1").expect("found");
        assert_eq!(name, "TOPO1");
        // Same point set through the same Delaunay builder → identical TIN
        // (node order may differ; compare counts + plan area + volume-bearing
        // sums instead of raw vectors).
        assert_eq!(back.nodes.len(), surf.nodes.len());
        assert_eq!(back.triangles.len(), surf.triangles.len());
        assert!((back.area_2d() - surf.area_2d()).abs() < 1e-9);
    }

    #[test]
    fn surface_survives_dwg_save_reopen() {
        // The end-to-end story on stock acadrust (e88a9a6+, OCS #249): tag →
        // DWG bytes → reopen → rebuild by name. Records encode to EED on write
        // and decode back on read with no plugin-side codec.
        let mut doc = doc_with_tagged_mesh("EG");
        register_ls_app_ids(&mut doc);
        let bytes = DwgWriter::write_to_vec(&doc).expect("dwg write");
        let rt = DwgReader::from_stream(Cursor::new(bytes))
            .read()
            .expect("dwg read");
        let (name, surf) = find_surface_in_document(&rt, "EG")
            .expect("surface recoverable after DWG round-trip");
        assert_eq!(name, "EG");
        assert_eq!(surf.nodes, sample_surface().nodes);
        assert_eq!(surf.triangles, sample_surface().triangles);
    }

    // ── #58 / #60 / #61: inverse by point, PNEZD export, point creation ──

    /// A drawing holding the five #38 points, imported with LS_PNEZD (labels
    /// tagged), and the temp folder the test may write in.
    fn five_point_drawing(tag: &str) -> (TestHost, std::path::PathBuf) {
        crate::state::state().label_fields = crate::state::LabelFields::default();
        crate::state::state().suppress_labels = false;
        let dir = std::env::temp_dir().join(format!("ls_{tag}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("pts.csv");
        std::fs::write(
            &src,
            "1,5000.000,1000.000,100.00,IP\n2,5000.000,1036.000,101.25,IP\n3,5050.000,1100.000,99.80,TREE\n\
             4,4990.100,1080.400,100.40,CP\n5,5025.000,1050.000,100.10,CP\n",
        )
        .unwrap();
        let mut host = TestHost::new();
        import_pnezd(&mut host, &format!("LS_PNEZD {}", src.display()));
        (host, dir)
    }

    fn point_handle(host: &TestHost, number: &str) -> codec::Handle {
        survey_points(host).into_iter().find(|(_, p)| p.number == number).unwrap().0
    }

    fn label_handle(host: &TestHost, number: &str) -> codec::Handle {
        *label_numbers(host).iter().find(|(_, n)| n.as_str() == number).unwrap().0
    }

    /// How many TIN edges are drawn for surface `name`.
    fn tin_edges(host: &TestHost, name: &str) -> usize {
        host.doc
            .entities()
            .filter(|e| matches!(e, EntityType::Line(_)))
            .filter(|e| matches!(surface_tag(e), Some((n, "TIN")) if n == name))
            .count()
    }

    /// #89: LS_SURFACE without a file builds from the selected drawing
    /// points; rebuilding under the same name replaces the old edges.
    #[test]
    fn surface_from_selected_points() {
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("surf_sel");
        host.selected = ["1", "2", "3", "4"].iter().map(|n| point_handle(&host, n)).collect();
        assert!(dispatch_verb(&mut host, "LS_SURFACE", "LS_SURFACE name=t89sel"));
        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        assert_eq!(crate::state::state().get_surface("T89SEL").map(|s| s.nodes.len()), Some(4));
        let first = tin_edges(&host, "T89SEL");
        assert!(first >= 5, "{first} edges");

        // A selected label stands for its point.
        host.selected = vec![
            point_handle(&host, "1"),
            point_handle(&host, "2"),
            point_handle(&host, "3"),
            point_handle(&host, "4"),
            label_handle(&host, "5"),
        ];
        assert!(dispatch_verb(&mut host, "LS_SURFACE", "LS_SURFACE name=T89SEL"));
        assert_eq!(crate::state::state().get_surface("T89SEL").map(|s| s.nodes.len()), Some(5));
        let second = tin_edges(&host, "T89SEL");
        assert_eq!(second, crate::state::state().get_surface("T89SEL").unwrap().edges().len());
        assert!(host.log.last().unwrap().contains(&format!("replaced {first} old edges")), "{:?}", host.log.last());
        // LS_VOLUME / LS_DATUM find it in the drawing by name.
        assert_eq!(find_surface_in_document(&host.doc, "t89sel").map(|(_, s)| s.nodes.len()), Some(5));
    }

    /// #89: with nothing selected, LS_SURFACE gathers a selection and Enter
    /// dispatches the build.
    #[test]
    fn surface_prompts_for_a_selection() {
        use ocs_plugin_api::host::CommandStep;
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("surf_pick");
        assert!(dispatch_verb(&mut host, "LS_SURFACE", "LS_SURFACE"));
        let mut pick = host.interactive.take().expect("selection prompt");
        assert!(pick.is_selection_gathering() && pick.accepts_drag_selection());

        let two = vec![point_handle(&host, "1"), point_handle(&host, "2")];
        assert!(matches!(pick.on_selection_complete(two), CommandStep::NeedPoint));
        assert!(matches!(pick.on_enter(), CommandStep::NeedPoint), "two points must not build");
        assert!(pick.prompt().contains("at least 3"), "{}", pick.prompt());

        let all: Vec<_> = survey_points(&host).into_iter().map(|(h, _)| h).collect();
        pick.on_selection_complete(all);
        let CommandStep::Dispatch(next) = pick.on_enter() else { panic!("Enter should dispatch the build") };
        assert_eq!(next, "LS_SURFACE name=POINTS picked");
        assert!(dispatch_verb(&mut host, "LS_SURFACE", &next));
        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        assert_eq!(crate::state::state().get_surface("POINTS").map(|s| s.nodes.len()), Some(5));
        assert!(tin_edges(&host, "POINTS") > 0);
    }

    /// Survey points 1..3 and, rotated 30°, scaled 1.0002 and shifted,
    /// their targets 101..103. Returns the transform `(E, N) -> (E', N')`.
    fn helmert_drawing() -> (TestHost, impl Fn(f64, f64) -> (f64, f64)) {
        let (s, th) = (1.0002_f64, 30.0_f64.to_radians());
        let map = move |e: f64, n: f64| {
            (s * (th.cos() * e - th.sin() * n) + 250.0, s * (th.sin() * e + th.cos() * n) - 80.0)
        };
        let mut host = TestHost::new();
        for (i, (e, n)) in [(1000.0, 5000.0), (1100.0, 5000.0), (1000.0, 5100.0)].into_iter().enumerate() {
            let (te, tn) = map(e, n);
            for (num, e, n) in [(i + 1, e, n), (i + 101, te, tn)] {
                assert!(dispatch_verb(&mut host, "LS_POINT", &format!("LS_POINT {n} {e} 100 CP number={num}")));
            }
        }
        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        (host, map)
    }

    /// #89: typed drawing pairs fit exactly, and `apply` moves the sources
    /// onto their targets while the targets stay put.
    #[test]
    fn helmert_from_typed_point_pairs() {
        let _lock = finish_lock();
        let (mut host, map) = helmert_drawing();
        let before = survey_points(&host);
        assert!(dispatch_verb(&mut host, "LS_HELMERT", "LS_HELMERT 1=101 2=102 3=103 apply"));
        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l.contains("pair  1 (1 \u{2192} 101)")), "{:?}", host.log);
        assert!(host.log.last().unwrap().contains("3 target point(s) and their labels left in place"));

        let after = survey_points(&host);
        for (_, p) in &after {
            let (_, was) = before.iter().find(|(_, q)| q.number == p.number).unwrap();
            let want = if p.number.len() == 3 { (was.easting, was.northing) } else { map(was.easting, was.northing) };
            assert!((p.easting - want.0).abs() < 1e-6 && (p.northing - want.1).abs() < 1e-6, "{} at {:?}", p.number, (p.easting, p.northing));
        }

        host.log.clear();
        assert!(dispatch_verb(&mut host, "LS_HELMERT", "LS_HELMERT 1=999 2=102"));
        assert!(host.log.last().unwrap().contains("no Land Survey point numbered \"999\""), "{:?}", host.log);
    }

    /// #89: with no pairs, LS_HELMERT picks source then target, and Enter
    /// dispatches the fit with the mode.
    #[test]
    fn helmert_picks_pairs() {
        use ocs_plugin_api::host::CommandStep;
        let _lock = finish_lock();
        let (mut host, _) = helmert_drawing();
        assert!(dispatch_verb(&mut host, "LS_HELMERT", "LS_HELMERT stages"));
        let mut pick = host.interactive.take().expect("pick prompt");
        assert!(pick.needs_object_pick());
        let h = |n: &str| point_handle(&host, n);

        pick.on_object_pick(h("1"), [0.0; 3]);
        assert!(pick.prompt().contains("target point for 1"), "{}", pick.prompt());
        pick.on_object_pick(h("1"), [0.0; 3]);
        assert!(pick.prompt().contains("pick a different target"), "{}", pick.prompt());
        pick.on_object_pick(h("101"), [0.0; 3]);
        assert!(matches!(pick.on_enter(), CommandStep::NeedPoint), "one pair must not fit");
        pick.on_object_pick(h("2"), [0.0; 3]);
        pick.on_object_pick(h("102"), [0.0; 3]);
        let CommandStep::Dispatch(next) = pick.on_enter() else { panic!("Enter should dispatch the fit") };
        assert_eq!(next, "LS_HELMERT picked stages");

        assert!(dispatch_verb(&mut host, "LS_HELMERT", &next));
        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l.contains("pair  2 (2 \u{2192} 102)")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l.contains("stage entities")), "{:?}", host.log);
    }

    /// #89: shots typed to drawing points solve the station.
    #[test]
    fn resect_from_typed_shots() {
        let _lock = finish_lock();
        let mut host = TestHost::new();
        let knowns = [(1, 1000.0, 5000.0), (2, 1100.0, 5000.0), (3, 1050.0, 5100.0)];
        for (num, e, n) in knowns {
            assert!(dispatch_verb(&mut host, "LS_POINT", &format!("LS_POINT {n} {e} 100 CP number={num}")));
        }
        let (se, sn) = (1040.0_f64, 5030.0_f64);
        let shots: Vec<String> = knowns
            .iter()
            .map(|(num, e, n)| {
                let az = (e - se).atan2(n - sn).to_degrees().rem_euclid(360.0);
                format!("{num},{az:.8},{:.6}", (e - se).hypot(n - sn))
            })
            .collect();
        assert!(dispatch_verb(&mut host, "LS_RESECT", &format!("LS_RESECT {}", shots.join(" "))));
        assert!(!host.log.iter().any(|l| l.starts_with("ERROR")), "{:?}", host.log);
        assert!(host.log.iter().any(|l| l.contains("station (E,N) : 1040.0000, 5030.0000")), "{:?}", host.log);

        host.log.clear();
        assert!(dispatch_verb(&mut host, "LS_RESECT", "LS_RESECT 1,10,50 9,20,50"));
        assert!(host.log.last().unwrap().contains("no Land Survey point numbered \"9\""), "{:?}", host.log);
    }

    /// Run AI tool `name` and parse its JSON result.
    fn call_tool(host: &mut TestHost, name: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        crate::tools::call(host, name, &args.to_string()).map(|text| serde_json::from_str(&text).expect("tool result is JSON"))
    }

    /// Every tool has a client-addressable name and an object schema that parses.
    #[test]
    fn tool_schemas_are_object_json() {
        let tools = crate::tools::tools();
        assert_eq!(tools.len(), 3);
        for t in &tools {
            assert!(t.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'), "{}", t.name);
            let schema: serde_json::Value = serde_json::from_str(&t.input_schema)
                .unwrap_or_else(|e| panic!("{} schema: {e}\n{}", t.name, t.input_schema));
            assert_eq!(schema["type"], "object", "{}", t.name);
            assert_eq!(schema["additionalProperties"], false, "{}", t.name);
        }
        let mut names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 3, "tool names repeat");
    }

    /// #89 tools: `ls_build_surface` builds from listed point numbers
    /// (strings or integers) and refuses an unknown one.
    #[test]
    fn tool_builds_surface_from_listed_points() {
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("tool_surf");
        let out = call_tool(&mut host, "ls_build_surface", serde_json::json!({"name": "t89tool", "points": ["1", "2", 3, "4"]})).unwrap();
        assert_eq!(out["surface"], "T89TOOL");
        assert_eq!(out["source"], "points");
        assert_eq!(out["points"], 4);
        assert_eq!(out["edges"].as_u64().unwrap() as usize, tin_edges(&host, "T89TOOL"));
        assert!(out["plan_area"].as_f64().unwrap() > 0.0);

        // Nothing listed or selected: every point.
        let out = call_tool(&mut host, "ls_build_surface", serde_json::json!({"name": "t89tool"})).unwrap();
        assert_eq!((out["source"].as_str(), out["points"].as_u64()), (Some("all"), Some(5)));
        assert!(out["replaced_edges"].as_u64().unwrap() > 0);

        let err = call_tool(&mut host, "ls_build_surface", serde_json::json!({"points": ["1", "2", "77"]})).unwrap_err();
        assert!(err.contains("\"77\""), "{err}");
        assert!(call_tool(&mut host, "ls_nope", serde_json::json!({})).unwrap_err().contains("unknown tool"));
    }

    /// #89 tools: `ls_helmert` returns the fit and applies it with the
    /// targets kept in place.
    #[test]
    fn tool_helmert_fits_and_applies() {
        let _lock = finish_lock();
        let (mut host, map) = helmert_drawing();
        let pairs = serde_json::json!([{"source": 1, "target": "101"}, {"source": "2", "target": 102}, {"source": "3", "target": "103"}]);
        let out = call_tool(&mut host, "ls_helmert", serde_json::json!({"pairs": pairs})).unwrap();
        assert!((out["scale"].as_f64().unwrap() - 1.0002).abs() < 1e-9, "{out}");
        assert!((out["rotation_deg"].as_f64().unwrap() - 30.0).abs() < 1e-7, "{out}");
        assert!(out["rms"].as_f64().unwrap() < 1e-6);
        assert_eq!(out["residuals"][1]["source"], "2");
        assert!(out["applied_entities"].is_null());

        let out = call_tool(&mut host, "ls_helmert", serde_json::json!({"pairs": pairs, "mode": "apply"})).unwrap();
        assert_eq!(out["kept_target_points"], 3);
        assert!(out["applied_entities"].as_u64().unwrap() >= 3);
        let p1 = survey_points(&host).into_iter().find(|(_, p)| p.number == "1").unwrap().1;
        let want = map(1000.0, 5000.0);
        assert!((p1.easting - want.0).abs() < 1e-6 && (p1.northing - want.1).abs() < 1e-6);
    }

    /// #89 tools: `ls_resect` returns the solved station.
    #[test]
    fn tool_resect_returns_the_station() {
        let _lock = finish_lock();
        let mut host = TestHost::new();
        let knowns = [(1, 1000.0, 5000.0), (2, 1100.0, 5000.0), (3, 1050.0, 5100.0)];
        for (num, e, n) in knowns {
            assert!(dispatch_verb(&mut host, "LS_POINT", &format!("LS_POINT {n} {e} 100 CP number={num}")));
        }
        let (se, sn) = (1040.0_f64, 5030.0_f64);
        let shots: Vec<serde_json::Value> = knowns
            .iter()
            .map(|(num, e, n)| {
                serde_json::json!({
                    "point": num,
                    "direction": (e - se).atan2(n - sn).to_degrees().rem_euclid(360.0),
                    "distance": (e - se).hypot(n - sn),
                })
            })
            .collect();
        let out = call_tool(&mut host, "ls_resect", serde_json::json!({"shots": shots})).unwrap();
        assert_eq!(out["method"], "combined");
        assert!((out["station"]["e"].as_f64().unwrap() - se).abs() < 1e-6, "{out}");
        assert!((out["station"]["n"].as_f64().unwrap() - sn).abs() < 1e-6, "{out}");
        assert_eq!(out["rays"], 3);
        assert_eq!(out["residuals"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn inverse_by_point_numbers() {
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("inv_num");
        host.log.clear();
        inverse(&mut host, "LS_INVERSE 1 2");
        let line = host.log.last().unwrap();
        assert!(line.starts_with("LS_INVERSE: 1 \u{2192} 2: distance 36.0000, azimuth 90.0000"), "{line}");
        assert!(line.ends_with("\u{394}Z +1.2500"), "{line}");

        inverse(&mut host, "LS_INVERSE 1 99");
        assert!(host.log.last().unwrap().starts_with("ERROR: LS_INVERSE: no Land Survey point numbered \"99\""));
        inverse(&mut host, "LS_INVERSE 1 2 3");
        assert!(host.log.last().unwrap().contains("expected 2 point numbers or 4 coordinates, got 3"));
    }

    #[test]
    fn inverse_by_point_numbers_draws() {
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("inv_draw");
        inverse(&mut host, "LS_INVERSE 1 2 draw");
        let lines = host.doc.entities().filter(|e| e.common().layer == "LS-INVERSE").count();
        assert_eq!(lines, 1, "one inverse line");
    }

    #[test]
    fn inverse_of_two_selected_points_accepts_labels() {
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("inv_sel");
        // The point 1 marker and point 2's label, as a user might pick them.
        host.selected = vec![point_handle(&host, "1"), label_handle(&host, "2")];
        inverse(&mut host, "LS_INVERSE");
        assert!(host.log.last().unwrap().starts_with("LS_INVERSE: 1 \u{2192} 2: distance 36.0000"));
        assert!(host.interactive.is_none());

        // A point and its own label are one point, not two.
        host.selected = vec![point_handle(&host, "1"), label_handle(&host, "1")];
        inverse(&mut host, "LS_INVERSE");
        assert!(host.log.last().unwrap().contains("select exactly two Land Survey points"), "{:?}", host.log.last());
    }

    #[test]
    fn inverse_pick_chains_from_the_last_point() {
        use ocs_plugin_api::host::CommandStep;
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("inv_pick");
        let (label1, h2) = (label_handle(&host, "1"), point_handle(&host, "2"));
        inverse(&mut host, "LS_INVERSE");
        let mut cmd = host.interactive.take().expect("no selection starts a pick");
        assert!(cmd.needs_object_pick());
        assert!(cmd.prompt().contains("pick the first point"));

        // First pick by label, then by the point itself.
        assert!(matches!(cmd.on_object_pick(label1, [0.0; 3]), CommandStep::NeedPoint));
        assert!(cmd.prompt().contains("from 1,"));
        assert!(matches!(cmd.on_object_pick(h2, [1036.0, 5000.0, 0.0]), CommandStep::NeedPoint));
        assert!(cmd.prompt().starts_with("1 \u{2192} 2: distance 36.0000"), "{}", cmd.prompt());

        // A free click near point 5 picks it, chained from 2.
        assert!(matches!(cmd.on_point([1050.2, 5025.1, 0.0]), CommandStep::NeedPoint));
        assert!(cmd.prompt().starts_with("2 \u{2192} 5:"), "{}", cmd.prompt());

        // A click far from any point is refused without losing the chain.
        cmd.on_point([0.0, 0.0, 0.0]);
        assert!(cmd.prompt().starts_with("not a Land Survey point"), "{}", cmd.prompt());
        assert!(cmd.prompt().contains("from 5,"));
        assert!(matches!(cmd.on_enter(), CommandStep::Done));
    }

    #[test]
    fn inverse_pick_with_draw_commits_each_course() {
        use ocs_plugin_api::host::CommandStep;
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("inv_pickdraw");
        let (h1, h2) = (point_handle(&host, "1"), point_handle(&host, "2"));
        inverse(&mut host, "LS_INVERSE draw");
        let mut cmd = host.interactive.take().unwrap();
        cmd.on_object_pick(h1, [0.0; 3]);
        match cmd.on_object_pick(h2, [0.0; 3]) {
            CommandStep::CommitMany(es) => {
                assert_eq!(es.len(), 3, "line + bearing + distance");
                assert!(es.iter().all(|e| !e.common().layer.is_empty()));
            }
            _ => panic!("draw commits the course"),
        }
    }

    #[test]
    fn coordinate_inverse_is_unchanged() {
        let mut host = TestHost::new();
        inverse(&mut host, "LS_INVERSE 1000 2000 1000 2036");
        assert!(host.log[0].starts_with("LS_INVERSE: distance 36.0000, azimuth 90.0000"), "{:?}", host.log);
    }

    #[test]
    fn pnezd_export_round_trips_the_import() {
        let _lock = finish_lock();
        let (mut host, dir) = five_point_drawing("pnezdout");
        let out = dir.join("out file.csv");
        export_pnezd(&mut host, &format!("LS_PNEZDOUT {} dp=3", out.display()));
        assert!(host.log.last().unwrap().starts_with("LS_PNEZDOUT: wrote 5 point(s)"), "{:?}", host.log.last());
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(
            text,
            "1,5000.000,1000.000,100.000,IP\r\n2,5000.000,1036.000,101.250,IP\r\n3,5050.000,1100.000,99.800,TREE\r\n\
             4,4990.100,1080.400,100.400,CP\r\n5,5025.000,1050.000,100.100,CP\r\n"
        );

        // Re-import into a fresh drawing: same points.
        let mut again = TestHost::new();
        import_pnezd(&mut again, &format!("LS_PNEZD {}", out.display()));
        let pts = |h: &TestHost| survey_points(h).into_iter().map(|(_, p)| p).collect::<Vec<_>>();
        assert_eq!(pts(&again), pts(&host));
    }

    #[test]
    fn pnezd_export_filters_and_formats() {
        let _lock = finish_lock();
        let (mut host, dir) = five_point_drawing("pnezdout_opts");
        let out = dir.join("search.txt");
        let read = || std::fs::read_to_string(&out).unwrap();

        export_pnezd(&mut host, &format!("LS_PNEZDOUT {} range=2-3,5 penzd tab dp=1", out.display()));
        assert_eq!(read(), "2\t1036.0\t5000.0\t101.2\tIP\r\n3\t1100.0\t5050.0\t99.8\tTREE\r\n5\t1050.0\t5025.0\t100.1\tCP\r\n");

        // Selected points (a label counts as its point), written in number order.
        host.selected = vec![label_handle(&host, "4"), point_handle(&host, "1")];
        export_pnezd(&mut host, &format!("LS_PNEZDOUT {} selected dp=0", out.display()));
        assert_eq!(read(), "1,5000,1000,100,IP\r\n4,4990,1080,100,CP\r\n");

        host.selected.clear();
        export_pnezd(&mut host, &format!("LS_PNEZDOUT {} selected", out.display()));
        assert!(host.log.last().unwrap().contains("no Land Survey points (or their labels) are selected"));
        export_pnezd(&mut host, &format!("LS_PNEZDOUT {} range=50-60", out.display()));
        assert!(host.log.last().unwrap().contains("no Land Survey points in that range"));
        export_pnezd(&mut host, &format!("LS_PNEZDOUT {} range=9-1", out.display()));
        assert!(host.log.last().unwrap().contains("cannot read \"range=9-1\""));
        export_pnezd(&mut host, "LS_PNEZDOUT");
        assert!(host.log.last().unwrap().starts_with("Usage: LS_PNEZDOUT"));
    }

    #[test]
    fn create_point_numbers_tags_and_labels_like_an_import() {
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("lspoint");
        let label_h = existing_label_height(&host).unwrap();

        create_point(&mut host, "LS_POINT 5010.5 1020.25 99.5 SRCH IP 2");
        assert!(host.log.last().unwrap().starts_with("LS_POINT: created point 6: N 5010.500  E 1020.250  Z 99.500  SRCH IP 2"),
            "{:?}", host.log.last());
        let (h6, p6) = survey_points(&host).into_iter().find(|(_, p)| p.number == "6").unwrap();
        assert_eq!(p6.description, "SRCH IP 2");
        assert_eq!(host.doc.get_entity(h6).unwrap().common().layer, "LS-PT-SRCH");
        // Its number label is tagged and sized like the imported ones.
        let lh = label_handle(&host, "6");
        match host.doc.get_entity(lh).unwrap() {
            EntityType::Text(t) => assert!((t.height - label_h).abs() < 1e-9),
            _ => panic!("label is text"),
        }

        // Two coordinates only: elevation 0, next number 7.
        create_point(&mut host, "LS_POINT 5000 1000");
        assert!(host.log.last().unwrap().starts_with("LS_POINT: created point 7: N 5000.000  E 1000.000  Z 0.000."));
    }

    #[test]
    fn create_point_refuses_duplicates_unless_overwrite() {
        let _lock = finish_lock();
        let (mut host, _) = five_point_drawing("lspoint_dup");
        create_point(&mut host, "LS_POINT 5000 1000 number=3");
        assert!(host.log.last().unwrap().contains("point 3 already exists"));

        create_point(&mut host, "LS_POINT 5001 1001 50 MOVED number=3 overwrite");
        assert!(host.log.last().unwrap().starts_with("LS_POINT: replaced point 3"), "{:?}", host.log.last());
        let threes: Vec<_> = survey_points(&host).into_iter().filter(|(_, p)| p.number == "3").collect();
        assert_eq!(threes.len(), 1);
        assert_eq!(threes[0].1.description, "MOVED");
        assert_eq!(label_numbers(&host).values().filter(|n| n.as_str() == "3").count(), 1, "old label gone");

        create_point(&mut host, "LS_POINT 5000");
        assert!(host.log.last().unwrap().starts_with("Usage: LS_POINT"));
        create_point(&mut host, "LS_POINT 5000 1000 number=");
        assert!(host.log.last().unwrap().contains("number= needs a point number"));
    }

    #[test]
    fn created_point_can_be_inversed_and_exported() {
        let _lock = finish_lock();
        let (mut host, dir) = five_point_drawing("lspoint_flow");
        create_point(&mut host, "LS_POINT 5000 1072 100 SRCH number=101");
        inverse(&mut host, "LS_INVERSE 2 101");
        assert!(host.log.last().unwrap().starts_with("LS_INVERSE: 2 \u{2192} 101: distance 36.0000"));
        let out = dir.join("to-collector.csv");
        export_pnezd(&mut host, &format!("LS_PNEZDOUT {} range=101 dp=3", out.display()));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "101,5000.000,1072.000,100.000,SRCH\r\n");
    }
}

