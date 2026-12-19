# Land Survey (`opencad.landsurvey`)

An external [Open CAD Studio](https://github.com/HakanSeven12/OpenCADStudio)
add-on: survey points, PNEZD & LandXML import, TIN surfaces, earthwork volumes,
COGO, and coordinate transforms. Domain math lives in the host-free `landsurvey`
engine crate (`crates/landsurvey/`), which is `std`/WASM-capable and has no CAD
dependency; a headless `landsurvey-cli` exercises the same engine and dumps DXF.

## Commands

| Command | Source | Description |
|---------|--------|-------------|
| `LS_PNEZD <path> [pnezd\|penzd] [detail] [preview]` | ribbon file dialog | Import a points file as labeled `Point` entities. Reads PNEZD or **PENZD** column order: the ribbon has an **Import PNEZD** and an **Import PENZD** button, and on the command line the order keyword may come before or after the path; delimiter (comma / tab / semicolon / spaces) auto-detected, with CSV-style quoted fields, and in semicolon files decimal commas with optional dotted thousands (`7.395.000,000`, as Excel pt-BR exports); UTF-8, UTF-16 and Windows-1252 files and LF / CRLF / CR line endings all read; lines with non-numeric or non-finite (`NaN`, `inf`) coordinates are skipped and counted; alphanumeric point names kept. Each point goes on a per-feature-code layer `LS-PT-<CODE>`, with its elevation as Z. Points are labelled with the fields `LS_POINTLABEL` chose (the number by default; `detail` labels all three for this import), each field on its own layer, and every label is tagged `LANDSURVEY_LABEL` with its point's number, description and elevation, so selecting a label shows the point's data. `preview` reports count / order / sample rows without drawing. World map: X=Easting, Y=Northing, Z=Elevation. |
| `LS_PNEZDOUT <file> [pnezd\|penzd] [selected] [range=1-50,100] [tab] [dp=<n>]` | command line | Write the Land Survey points to a point file for the data collector, in point-number order: all of them, the `selected` ones (a selected label stands for its point) or a `range=` of numbers (ranges and single names, comma separated). PNEZD order by default, or PENZD; comma- or `tab`-delimited, CRLF line ends, coordinates to `dp=` decimal places (default 4); a description containing the delimiter is quoted. An existing file is replaced. `LS_PNEZD` reads the file back unchanged. |
| `LS_POINT <N> <E> [Z] [description] [number=<n>] [overwrite]` | command line | Create a Land Survey point from typed coordinates — a search point, say — tagged, layered by code and labelled exactly like an imported one, its labels sized to match those already drawn. The number defaults to the next free one; an existing number is refused unless `overwrite`, which replaces that point and its labels. Type the elevation before a description that starts with a number. |
| `LS_RAW <path> [detail] [preview]` (alias `LS_RW5`) | ribbon file dialog | Import a data collector **raw file**, the format detected from its content: TDS / Carlson **RW5**, as written by FieldGenius (`.raw`), SurvCE and TDS collectors, or **Sokkia SDR** (SDR2x / SDR33, field widths detected per file). **RW5:** Setups (`OC`/`BK`), instrument and rod heights (`LS`), sideshots, foresights and traverse shots (`SS`/`FS`/`TR`) are reduced to coordinates: plane reduction, face-2 shots folded to face 1, offsets taken from the observation FieldGenius writes after its `OF` records, and the `MO` scale factor, EDM offset and curvature/refraction honoured. Points import like `LS_PNEZD` (labels, `LS-PT-<CODE>` layers, `LANDSURVEY_POINT` XDATA). Each setup's QC is printed: the station coordinates the collector stored against ours, the backsight distance and elevation checks, and repeated shots of a point (check shots, face 2), keeping the first. GNSS (`GPS`) records are not reduced yet; they are counted and reported. **SDR:** station (`02`) and coordinate (`08`) records are imported exactly as the collector wrote them, numeric ids without leading zeros (as MicroSurvey shows them); `09` observations with a distance are reduced from the `07` backsight orientation (curvature and refraction applied when the file's notes say the collector did; sea-level and atmospheric corrections are reported, not applied); angle-only observations are counted. QC also compares each backsight's recorded azimuth with the azimuth from coordinates. `preview` reports without drawing. Headless: `landsurvey-cli raw <file> [--csv out.csv]`. |
| `LS_SURFACE [name=<NAME>]` · `LS_SURFACE <path> [name=<NAME>]` | ribbon (**Build Surface** / **Surface File**) / command line | Build a TIN, draw it on `LS-TIN-<NAME>`, and retain it by name for `LS_VOLUME`, `LS_DATUM` and `LS_CONTOURS`. Without a file it uses **Land Survey points in the drawing**: the selected points (a selected label stands for its point), or, with nothing selected, it prompts you to select them (click or window) and Enter builds. The surface is named `POINTS` unless you give `name=`, e.g. `name=TOP` and `name=BOTTOM` for `LS_VOLUME`. With a PNEZD or **LandXML** file it builds from the file, named after it. Rebuilding a surface of the same name replaces its TIN edges. |
| `LS_LANDXML <path> [points] [parcels] [features] [surfaces] [alignments] [preview]` | ribbon file dialog | Import LandXML. **`<CgPoints>`** become Land Survey points, the same as `LS_PNEZD`: `LS-PT-<CODE>` layers, `LANDSURVEY_POINT` XDATA and labels. `pntRef` points are resolved. **`<Parcels>`** become closed LWPolylines on `LS-PARCEL`, with arcs as bulges and a `LANDSURVEY_PARCEL [name, desc]` tag. Each lot is labelled on `LS-PARCEL-LABEL` with its name and area (m², or sq ft and acres) at the file's `<Center>`, or at the area centroid when there is none. Every lot's area is recomputed from its lines and arcs and checked against the file's `area`. **`<PlanFeatures>`** become LWPolylines on `LS-FEATURE`, tagged `LANDSURVEY_FEATURE`. **TIN `<Surface>`s** become `Mesh` entities on `LS-TIN-<NAME>`, retained by name for LS_VOLUME / LS_DATUM; invisible `<F i="1">` faces are skipped. **`<Alignments>`** draw as centrelines on `LS-ALIGN`, with clothoid spirals evaluated exactly and densified, and station ticks and labels on `LS-ALIGN-LABEL` at every geometry point and at a round interval. Their **profiles** draw as a 10:1 profile view below the plan: grid on `LS-PROF-GRID`, the PVI line on `LS-PROF-PVI`, finished grade with parabolic vertical curves on `LS-PROF-FG`, and ground profiles on `LS-PROF-EG`. Their **cross sections** draw as 5:1 section views in rows below that, on `LS-XSEC` / `LS-XSEC-EG` / `LS-XSEC-LABEL`. `<P>`/`<CgPoint>` text is `northing easting [elev]`, mapped to X=E, Y=N, Z=Z, and units are kept as-is. Unsymmetrical or circular vertical curves are drawn as symmetric parabolas, with a warning. Naming kinds imports only those; `preview` only reports. Also handles the host's `LANDXMLIMPORT` verb (OpenCADStudio #157). |
| `LS_LANDXMLOUT <path> [points] [parcels] [features] [surfaces] [alignments] [metric\|imperial]` | ribbon (prints usage) / command line | Export LandXML 1.2 from what is drawn now. **Points:** Land Survey points; the code is the description's first word. **Parcels:** tagged parcels, plus any closed LWPolyline on a layer containing PARCEL, LOT, PROPERTY or BOUNDARY, named `Parcel <n>`. Bulges become `<Curve>`s, the area is computed from the boundary, and `<Center>` is where the lot's name label now sits, or the area centroid. **Features:** tagged plan features. **Surfaces:** every named TIN. **Alignments:** each centreline, with lines, arcs and `<Spiral>`s with a computed PI; spirals off a tangent also get tangent lengths. Its profiles and cross sections are read back from their views, so edits to the drawn PVI line or sections export. Units default to those of the last `LS_LANDXML` import, else metric. |
| `LS_VOLUME [<top> <bottom>] [grid] [draw]` | ribbon / command line | Earthwork cut/fill/net between two surfaces (by name — defaults to `top`/`bottom` — or file paths). Exact TIN overlay; optional grid method and drawn TINs + cut/fill line + label. |
| `LS_DATUM <surface> <elev>` | command line | Cut/fill of one surface vs a horizontal datum, with the datum contour and a label. |
| `LS_CONTOURS <surface> [minor-interval=0.5] [major-every=5]` | command line | Generate 3D contour polylines from a named TIN surface. Minor contours use `LS-CONTOUR-MIN`; every `major-every`-th interval uses `LS-CONTOUR-MAJ`. Re-running replaces contours belonging to that surface. |
| `LS_RTS <baseN> <baseE> <rot> <scale> [<toN> <toE>]` | command line | Rotate / Translate / Scale every entity about a base point. |
| `LS_HELMERT [<src>=<dst> ...] [apply\|stages\|anim\|teach]` · `LS_HELMERT <pairs_file> [mode]` | ribbon (**Helmert** / **Helmert File**) / command line | Least-squares 2-D conformal fit from control pairs. Pairs come from **Land Survey points in the drawing**, typed as point numbers (`LS_HELMERT 1=101 2=102 3=103`, source = target) or, with none typed, picked: click a source point, then the point it should land on, repeat, and press Enter to fit (at least 2 pairs). With pairs from the drawing, `apply` leaves the target points and their labels in place. Or from a file of `srcN,srcE,dstN,dstE` lines; prints a 7-step report. `stages` draws the annotated transform stages; `apply` transforms the drawing; `anim`/`teach` export an animated-SVG explainer (`teach` amplifies near-grid fits). |
| `LS_RESECT <point>,<direction>[,<distance>] ...` · `LS_RESECT <shots.csv>` — each `[anim]` | command line | Free-station resection: solve the occupied (unknown) point from shots to known control. Type the shots to **Land Survey points in the drawing** as `point,direction[,distance]`, direction in decimal degrees (`LS_RESECT 101,45.5,120.3 102,130.25,98.1 103,250,110.4`), or give a CSV of `knownN, knownE, direction_deg[, distance][, name]` lines. Combined (direction + distance, least-squares, EDM scale check) with ≥2 distance shots, else angle-only three-point (Tienstra, danger-circle guard) for 3 angle shots. Draws the station, rays to each known point, and a label on `LS-RESECT-STATION/KNOWN/RAYS/LABEL`. |
| `LS_IMPORTPLAN <path>` | ribbon file dialog | Import recognized plan geometry (the `plan2cad` / `plat2json` JSON) — lines / arcs / circles / texts / polylines onto their named layers. Ordered chains (`polylines`, alias `plines`) become LWPolylines (closed when the last point repeats the first); a vertex may carry a bulge (`[x, y, bulge]`, `tan(sweep/4)`, CCW positive) making its segment an arc. Flattened `lines`/`arcs` entries that restate a chain's edges or arc segments are skipped as duplicates. |
| `LS_INVERSE <P1> <P2>` · `LS_INVERSE <N1> <E1> <N2> <E2>` · `LS_INVERSE` — each `[draw] [anim]` | command line | Distance, azimuth and quadrant bearing between two points. Give two **point numbers** (`LS_INVERSE 1 2`, also reporting the elevation difference ΔZ) or two coordinate pairs. With no arguments, it inverses the **two selected points**, or, with nothing selected, lets you **pick points** in the drawing: each pick is inversed from the one before it, the result shows in the prompt, and Enter finishes. Wherever it takes a point, a point label stands for its point. `draw` draws each line on `LS-INVERSE` with bearing/distance labels (midpoint, perpendicular, rotated to the line and flipped to stay readable) in the current MicroSurvey label style — e.g. `N88°16'15"E` / `36.00` on `BEARING1` / `DISTANCE1`; `anim` exports an animated-SVG explainer. |
| `LS_LABELSTYLE [LOAD <config.json\|job.MSJ>] [BEARING <n>] [DISTANCE <n>] [SCALE <n>\|OFF] [METRIC\|IMPERIAL] [RESET]` | command line | Show or set the MicroSurvey (MsAnnotate) bearing/distance label styles: load the 10+10 styles from a MicroSurvey job's `config.json`, pick the current style by number, and set a plot scale (1:n) so text is sized from its leroy (60 = 0.06" on paper). Without a scale, labels are sized to the line. See `docs/msannotate-line-labels.md`. |
| `LS_LIST` | ribbon / command line | List each Land Survey point — number, easting / northing / elevation, description — read back from the geometry + `LANDSURVEY_POINT` record. |
| `LS_FINISH [lines] [symbols] [mode=strings\|xyz] [order=shot\|number] [scale=<n>] [preview]` | ribbon (Linework) / command line | **Field-to-finish linework.** Connects the Land Survey points already in the drawing into figures from their coded descriptions, in import order. **`mode=strings`** (default): the first word is a code plus a string number (`ER1`, `BLDG2`); every point with that word joins one figure, and words after it are notes, except the control words `B` (begin a new figure), `E` (end it), `CLS` (close it) and `PC` … `PT` (curve). **`mode=xyz`**: MicroSurvey prefix coding: `Z` line, `X` curve, `Y` sideshot spur, `.` close, and the first point with the bare code ends the line; use it with `order=number`, as MicroSurvey joins in point-number order. In both, `A*B` or `A.B` puts one point on two figures, and a figure that returns to its first point closes. Figures are LWPolylines on `LS-LN-<CODE>`, tagged `LANDSURVEY_FIGURE`; running it again replaces them, and `LS_LANDXMLOUT` exports them as plan features. Single-point strings and orphan sideshots/closes are reported. **With a code library** (`LS_LIBRARY`), only codes whose row has `CONNECT` set join, with or without a string number, and each figure takes the row's line layer, colour, linetype (when the drawing has it loaded), 2D or **3D** (a `Polyline3D` keeping elevations) and polyline width; codes missing from the library are listed. With a library, a figure layer the drawing lacks is **created** with the row's colour and linetype, so its figures stay by layer. Curve points are drawn straight for now. **Symbols:** every point whose code has one gets a plan symbol, from the British Columbia standard set of B.C. Reg. 229/2001 s. 29 (21 found and placed monument symbols, drawn for this project). With a library, a row's `SYMBOL` naming a MicroSurvey `ICM_*` block (`BLOCKS\ICM_FSIP.DWG`) uses the matching built-in, on `SYM LAYER` at `SYM SCALE`; other symbol drawings are reported, not read. With no library, `OIP`/`IP` (found/placed iron post), `OCM`, `ODIP`, `OAI`, `OAP`, `OLP`/`LP`, `OCP`/`CP`, `OTH` and `UMP` get theirs. Each symbol is defined once as a block `LS-SYM-<NAME>` in plotted mm and inserted at the plot scale (`scale=<n>`, else `LS_LABELSTYLE SCALE`, else 1:500) on `LS-SYM`, tagged `LANDSURVEY_SYMBOL`; where the host cannot define blocks they are drawn as plain geometry. A re-run replaces them. (See `docs/field-to-finish-design.md`.) `preview` reports without drawing. Headless: `landsurvey-cli finish <points.csv> [--library automap.csv] [--mode xyz] [--order number] [-o out.dxf]`; `landsurvey-cli symbols [-o sheet.svg]` draws the built-in symbols as a legend sheet. |
| `LS_LIBRARY [LOAD <library.csv> \| RESET \| SHOW]` | ribbon file dialog (Code Library) / command line | Load a feature code library in MicroSurvey's **AutoMAP CSV** format (any MSCAD version; columns found by header name). Codes are looked up as AutoMAP does: the whole description, then its first word, then `*` wildcards (`PIN*`, `*PIN`, `*PIN*`); a string-numbered code such as `TC2` also matches a `TC` row. `SHOW` (or no argument) lists each code's linework and symbol settings; `RESET` clears it. In XYZ mode a word that is itself a library code is never read as a prefix, so codes such as MoTI's `ZL` stay whole. Kept for the session. |
| `LS_AUTOLABEL [ON\|OFF]` | command line | Toggle whether `LS_PNEZD` draws point-number labels on import (default ON); no argument reports the current state. |
| `LS_POINTLABEL [NUMBER] [ELEVATION] [DESCRIPTION] \| ALL \| NONE` | command line | Choose which fields label the Land Survey points: the number on `LS-PTNUM`, the elevation (2 decimals; not drawn when 0) on `LS-PTELEV`, the description on `LS-PTDESC`, stacked up-right of the mark. Redraws the labels of the points already in the drawing, replacing the ones it drew before (labels from releases before 0.4.23 are untagged and stay), and later imports follow the choice. No argument reports it. |
| `LS_HELLO` | command line | Print the available commands. |

The file-dialog commands fire `ModuleEvent::PluginFileDialog`, so the host opens
a native file picker and dispatches `"<command> <path>"` back with the path's
original case preserved.

## TIN contours (`LS_CONTOURS`)

Syntax:

```text
LS_CONTOURS <surface> [minor-interval=0.5] [major-every=5]
```

For example, `LS_CONTOURS EG 0.5 5` generates contours for the
named TIN surface `EG` at elevation intervals of 0.5 drawing units.
Every fifth interval is a major contour. The interval must be positive
and finite, and `major-every` must be a positive integer.

Run `LS_CONTOURS` without arguments to open the Contour Wizard. Select a TIN
surface, minor interval, major contour frequency, and separate ACI colors for
major and minor contours. The wizard applies those colors to
`LS-CONTOUR-MAJ` and `LS-CONTOUR-MIN`, creating either layer if needed while
preserving the other properties of existing layers. The command line form
above remains available.

The output consists of 3D polylines with nominal contour elevations
as their Z coordinates. Major contours use `LS-CONTOUR-MAJ`;
minor contours use `LS-CONTOUR-MIN`. Each contour carries the
`LANDSURVEY_SURFACE` XDATA record with the surface name, kind
`CONTOUR`, and an additional elevation string.

Regeneration is surface-specific: the command builds the new geometry
before replacing existing contours tagged for that surface. An error
during contour calculation leaves the drawing unchanged; incomplete
entity insertion attempts to remove newly inserted entities while
preserving existing contours. If deletion of old entities fails, the
command reports the incomplete replacement so the user can review
duplicates and use Undo if necessary.

Contour endpoints are connected by shared TIN edge identifiers rather
than by approximate XY coordinates. If the requested contour elevation
exactly equals a TIN vertex elevation, the algorithm samples one
representable floating-point elevation above it to avoid ambiguous
vertex intersections. The resulting contour retains the requested
nominal Z value; this is a topological convention rather than an
exact-coordinate slice through the vertex.

The command rejects non-manifold TIN edges shared by more than two
triangles and contour topologies where more than two segments meet at
one crossing. It also rejects invalid intervals, non-finite TIN nodes,
and elevation ranges exceeding 10,000 intervals.

## AI tools (MCP)

The plugin offers three tools to clients of the host's automation bridge,
the MCP server in OpenCADStudio (host API v25 `tools()` / `call_tool()`). The
host lists them with the plugin (`plugins` read op), checks each call's
arguments against the tool's JSON Schema, and wraps the call in one undo step.
Each runs the same code as its command and returns JSON. Point numbers may be
strings or integers.

| Tool | Arguments | Returns |
|---|---|---|
| `ls_build_surface` | `name?` (default `POINTS`), `points?` (point numbers, ≥3; default: the selected points, else all) | `surface`, `layer`, `source`, `points`, `triangles`, `edges`, `replaced_edges`, `plan_area` |
| `ls_helmert` | `pairs` (`[{source, target}]`, ≥2), `mode?` (`fit` default, `stages`, `apply`) | `scale`, `rotation_deg`, `translation {e, n}`, `rms`, `max_residual`, `residuals [{source, target, residual}]`, `applied_entities`, `kept_target_points`, `stage_entities` |
| `ls_resect` | `shots` (`[{point, direction, distance?}]`, ≥2; direction in decimal degrees) | `station {e, n}`, `method` (`combined` / `three_point`), `orientation_deg`, `scale`, `rms`, `residuals`, `amplification`, `warning`, `rays` |

Other commands are reachable through the host's generic `run` op as command
lines (e.g. `LS_PNEZD <path> penzd`).

## XDATA

Domain data is stored on entities as XDATA (registered APPIDs, so it
round-trips through DWG/DXF) rather than in a side database.

| Application | Attached to | Record values |
|-------------|-------------|---------------|
| `LANDSURVEY_POINT` | each imported PNEZD `Point` | `[String(point_number), String(description)]` |
| `LANDSURVEY_PLAN` | each entity from an imported plan | `[String(source_filename)]` |
| `LANDSURVEY_SURFACE` | TIN edges, cut/fill lines, result labels | `[String(surface_name), String(kind)]` (kind: `TIN` / `CUTFILL` / `CONTOUR` / `LABEL`) |
| `LANDSURVEY_FIGURE` | each `LS_FINISH` figure (LWPolyline) | `[String(string), String(code), String(first_point), String(last_point), String(point_count)]` |
| `LANDSURVEY_SYMBOL` | each `LS_FINISH` symbol (block insert, or each piece of plain geometry) | `[String(point), String(code), String(symbol)]` |
| `LANDSURVEY_LABEL` | each point label (`Text`) | `[String(point_number), String(description), String(elevation), String(field)]` (field: `number` / `elevation` / `description`) |

## Build & install

```
cargo build --release        # → target/release/{lib,}opencad_landsurvey_plugin.{so,dll,dylib}
cargo test -p landsurvey     # exercise the host-free engine
```

In OCS: **Plugin Manager → Add repository →** `KevinGriffin-new/opencad-landsurvey-plugin`,
pick a compatible release, **Install**, then restart. The **Land Survey** tab
appears. See the OpenCADStudio `docs/plugin-architecture.md` for the loading and
ABI model.
