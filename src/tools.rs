//! AI tools (host API v25): structured versions of the drawing-point forms of
//! `LS_SURFACE`, `LS_HELMERT` and `LS_RESECT` (#89), for clients of the host's
//! automation bridge (MCP). Each tool runs the same code as its command and
//! returns the result as JSON instead of only printing it.
//!
//! The host checks the arguments against each tool's `input_schema` before
//! calling, and wraps the whole call in one undo step.

use ocs_plugin_api::host::{HostApi, PluginTool};
use serde_json::{json, Value};

use crate::dispatch::{self, point_by_number, survey_points};
use landsurvey::{pnezd::PnezdPoint, resection::ResectionShot};

/// A point number: a string, or an integer for clients that send `101`.
const POINT_NUMBER: &str = r#"{"type": ["string", "integer"]}"#;

/// The tools this plugin offers.
pub fn tools() -> Vec<PluginTool> {
    vec![
        PluginTool {
            name: "ls_build_surface".to_string(),
            description: "Build a TIN surface from Land Survey points in the drawing, draw its \
                          edges on layer LS-TIN-<NAME>, and keep it by name for LS_VOLUME, \
                          LS_DATUM and LS_CONTOURS. Uses the listed point numbers; without \
                          'points', the selected points, or every Land Survey point when none \
                          are selected. Rebuilding a surface of the same name replaces it. \
                          Returns the point, triangle and edge counts and the plan area."
                .to_string(),
            input_schema: format!(
                r#"{{
                    "type": "object",
                    "properties": {{
                        "name": {{"type": "string", "pattern": "^[A-Za-z0-9_-]+$",
                                  "description": "Surface name, e.g. TOP or BOTTOM for LS_VOLUME. Default POINTS."}},
                        "points": {{"type": "array", "items": {POINT_NUMBER}, "minItems": 3,
                                    "description": "Point numbers to build from."}}
                    }},
                    "additionalProperties": false
                }}"#
            ),
        },
        PluginTool {
            name: "ls_helmert".to_string(),
            description: "Least-squares 2-D conformal (Helmert: rotate, scale, translate) fit \
                          from pairs of Land Survey points in the drawing, each source point \
                          paired with the target it should land on. Mode 'fit' (default) only \
                          reports; 'stages' also draws the transform stages; 'apply' transforms \
                          every entity in the drawing except the target points and their \
                          labels. Returns scale, rotation, translation and residuals."
                .to_string(),
            input_schema: format!(
                r#"{{
                    "type": "object",
                    "properties": {{
                        "pairs": {{"type": "array", "minItems": 2, "items": {{
                            "type": "object",
                            "properties": {{"source": {POINT_NUMBER}, "target": {POINT_NUMBER}}},
                            "required": ["source", "target"],
                            "additionalProperties": false
                        }}}},
                        "mode": {{"enum": ["fit", "stages", "apply"]}}
                    }},
                    "required": ["pairs"],
                    "additionalProperties": false
                }}"#
            ),
        },
        PluginTool {
            name: "ls_resect".to_string(),
            description: "Free-station resection from shots to Land Survey points in the \
                          drawing: solves the occupied station. Combined least squares when at \
                          least 2 shots have distances, else angle-only three-point (exactly 3 \
                          shots). Directions are horizontal circle readings in decimal degrees. \
                          Draws the station, rays and a label. Returns the station (E, N), \
                          orientation and quality figures."
                .to_string(),
            input_schema: format!(
                r#"{{
                    "type": "object",
                    "properties": {{
                        "shots": {{"type": "array", "minItems": 2, "items": {{
                            "type": "object",
                            "properties": {{
                                "point": {POINT_NUMBER},
                                "direction": {{"type": "number"}},
                                "distance": {{"type": "number", "exclusiveMinimum": 0}}
                            }},
                            "required": ["point", "direction"],
                            "additionalProperties": false
                        }}}}
                    }},
                    "required": ["shots"],
                    "additionalProperties": false
                }}"#
            ),
        },
    ]
}

/// Run tool `name` with its JSON `arguments`; the result is JSON text.
pub fn call(host: &mut dyn HostApi, name: &str, arguments: &str) -> Result<String, String> {
    let args: Value = serde_json::from_str(arguments).map_err(|e| format!("arguments are not JSON: {e}"))?;
    let result = match name {
        "ls_build_surface" => build_surface(host, &args),
        "ls_helmert" => helmert(host, &args),
        "ls_resect" => resect(host, &args),
        _ => Err(format!("unknown tool '{name}'")),
    }?;
    Ok(result.to_string())
}

/// A point number argument as text.
fn number_text(v: &Value) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.trim().to_string()),
        Value::Number(n) => Ok(n.to_string()),
        other => Err(format!("{other} is not a point number")),
    }
}

/// The survey point numbered by `v`.
fn find_point(points: &[(codec::Handle, PnezdPoint)], v: &Value) -> Result<PnezdPoint, String> {
    let number = number_text(v)?;
    point_by_number(points, &number)
        .cloned()
        .ok_or_else(|| format!("no Land Survey point numbered \"{number}\" in the drawing"))
}

fn build_surface(host: &mut dyn HostApi, args: &Value) -> Result<Value, String> {
    let name = args["name"].as_str().unwrap_or("POINTS").to_ascii_uppercase();
    let (points, source) = match args["points"].as_array() {
        Some(list) => {
            let all = survey_points(host);
            let points = list.iter().map(|v| find_point(&all, v)).collect::<Result<Vec<_>, _>>()?;
            (points, "points")
        }
        None => {
            let selected = dispatch::selected_points(host);
            if selected.is_empty() {
                (survey_points(host).into_iter().map(|(_, p)| p).collect(), "all")
            } else {
                (selected, "selection")
            }
        }
    };
    let stats = dispatch::surface_from_points(host, &points, &name)?;
    Ok(json!({
        "surface": stats.name,
        "layer": stats.layer,
        "source": source,
        "points": stats.points,
        "triangles": stats.triangles,
        "edges": stats.edges,
        "replaced_edges": stats.replaced_edges,
        "plan_area": stats.plan_area,
    }))
}

fn helmert(host: &mut dyn HostApi, args: &Value) -> Result<Value, String> {
    let all = survey_points(host);
    let mut pairs = Vec::new();
    let mut numbers = Vec::new();
    for pair in args["pairs"].as_array().into_iter().flatten() {
        let src = find_point(&all, &pair["source"])?;
        let dst = find_point(&all, &pair["target"])?;
        if src.number == dst.number {
            return Err(format!("pair {} \u{2192} {} maps a point onto itself", src.number, dst.number));
        }
        pairs.push(((src.easting, src.northing), (dst.easting, dst.northing)));
        numbers.push((src.number, dst.number));
    }
    let mode = match args["mode"].as_str() {
        None | Some("fit") => "",
        Some(m) => m,
    };
    let out = dispatch::helmert_fit(host, &pairs, &numbers, mode)?;
    let residuals: Vec<Value> = numbers
        .iter()
        .zip(&out.residuals)
        .map(|((s, d), r)| json!({"source": s, "target": d, "residual": r}))
        .collect();
    Ok(json!({
        "scale": out.scale,
        "rotation_deg": out.rotation_deg,
        "translation": {"e": out.translation.0, "n": out.translation.1},
        "rms": out.rms,
        "max_residual": out.max_residual,
        "residuals": residuals,
        "applied_entities": out.applied,
        "kept_target_points": out.kept_targets,
        "stage_entities": out.stage_entities,
    }))
}

fn resect(host: &mut dyn HostApi, args: &Value) -> Result<Value, String> {
    let all = survey_points(host);
    let mut shots = Vec::new();
    for shot in args["shots"].as_array().into_iter().flatten() {
        let p = find_point(&all, &shot["point"])?;
        let direction_deg = shot["direction"]
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("shot to {}: direction is not a number", p.number))?;
        let distance = shot["distance"].as_f64().filter(|v| v.is_finite() && *v > 0.0);
        shots.push(ResectionShot { known: (p.easting, p.northing), direction_deg, distance, name: p.number });
    }
    let out = dispatch::resect_solve(host, &shots, false)?;
    let residuals: Vec<Value> =
        out.residuals.iter().map(|(name, r)| json!({"point": name, "residual": r})).collect();
    Ok(json!({
        "station": {"e": out.station.0, "n": out.station.1},
        "method": out.method,
        "orientation_deg": out.orientation_deg,
        "scale": out.scale,
        "rms": out.rms,
        "residuals": residuals,
        "amplification": out.amplification,
        "warning": out.warning,
        "rays": out.drawn_rays,
    }))
}
