//! Pattern files in and out without a window: a DXF or SVG file becomes a garment template,
//! and a garment becomes a print at its true size. The readers and the print are the
//! window's; what does not come across is reported instead of dropped quietly.
use crate::{
    authoring::Edit,
    garment::{
        GarmentTemplate, domain, dxf_aama, export, grading,
        meshing::MeshingSettings,
        presets,
        print_pdf::{self, Paper, PrintOptions},
        svg_import,
    },
    pattern_import,
};
use glam::{DVec2, DVec3};
use serde::Serialize;
use std::path::Path;

/// A piece as it was read.
#[derive(Clone, Debug, Serialize)]
pub struct PieceReport {
    pub id: String,
    pub name: String,
    pub size_mm: [f64; 2],
    pub boundaries: usize,
}

/// What a file held and what was left out of the garment.
#[derive(Clone, Debug, Serialize)]
pub struct ImportReport {
    pub format: String,
    pub pieces: Vec<PieceReport>,
    pub sizes: Vec<String>,
    pub not_imported: Vec<String>,
}

/// What was printed and what a print cannot hold.
#[derive(Clone, Debug, Serialize)]
pub struct PrintReport {
    pub format: String,
    pub paper: Option<String>,
    pub pages: usize,
    pub not_written: Vec<String>,
}

fn extension(path: &Path) -> String {
    (path.extension())
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The closed outlines that lie in no other one, and a line about each of the rest. Which of
/// two nested outlines is a hole, a cutting line or another size is not guessed.
fn outermost(outlines: &[(usize, String, &[DVec2])]) -> (Vec<usize>, Vec<String>) {
    let mut chosen = vec![];
    let mut inner = vec![];
    for (index, name, points) in outlines {
        let around = (outlines.iter())
            .find(|(other, _, ring)| other != index && domain::inside(points[0], ring));
        match around {
            Some((_, outer, _)) => inner.push(format!(
                "{name} lies inside {outer}: holes, sewing lines and nested sizes are not told \
                 apart"
            )),
            None => chosen.push(*index),
        }
    }
    (chosen, inner)
}

type Read = (Edit, String, Vec<String>);

/// Reads a DXF or SVG file into a new garment. `millimetres_per_unit` is for a generic DXF
/// without units, or with wrong ones.
pub fn import(
    path: &Path,
    millimetres_per_unit: Option<f64>,
) -> Result<(GarmentTemplate, ImportReport), String> {
    let mut empty = presets::empty();
    empty.name = (path.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (edit, format, not_imported) = match extension(path).as_str() {
        "svg" if millimetres_per_unit.is_some() => {
            return Err("An SVG carries its own units; the scale is for DXF files".into());
        }
        "svg" => import_svg(&empty, path)?,
        "dxf" => {
            let text = dxf_aama::load(path)?;
            if !dxf_aama::is_apparel(&text) {
                import_dxf(&empty, path, millimetres_per_unit)?
            } else if millimetres_per_unit.is_some() {
                return Err("An AAMA or ASTM file carries its own units".into());
            } else {
                import_apparel(&empty, path, &text)?
            }
        }
        _ => {
            return Err(format!(
                "{} is not a .dxf or .svg file; PDF patterns are not read yet",
                path.display()
            ));
        }
    };
    let template = edit.template;
    let pieces = (template.panels.iter())
        .map(|p| PieceReport {
            id: p.id.clone(),
            name: p.name.clone(),
            size_mm: [p.pattern.width * 1000., p.pattern.height * 1000.],
            boundaries: p.polygon.as_ref().map_or(4, |q| q.edges.len()),
        })
        .collect();
    let sizes = (template.grading.iter())
        .flat_map(|g| &g.groups)
        .flat_map(|g| g.sizes.iter().map(|s| s.name.clone()))
        .collect();
    let report = ImportReport {
        format,
        pieces,
        sizes,
        not_imported,
    };
    Ok((template, report))
}

fn import_svg(empty: &GarmentTemplate, path: &Path) -> Result<Read, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let drawing = svg_import::read_svg(&text, Default::default())?;
    let outlines: Vec<_> = (drawing.outlines.iter().enumerate())
        .map(|(i, o)| (i, o.name.clone(), o.points.as_slice()))
        .collect();
    let (chosen, inner) = outermost(&outlines);
    let edit = svg_import::prepare(
        empty,
        &drawing,
        &chosen,
        &empty.fabrics[0].id,
        MeshingSettings::default(),
        DVec3::ZERO,
    )?;
    let mut lost = drawing.losses;
    lost.extend(inner);
    Ok((edit, "SVG".into(), lost))
}

fn import_dxf(
    empty: &GarmentTemplate,
    path: &Path,
    millimetres_per_unit: Option<f64>,
) -> Result<Read, String> {
    let options = crate::garment::dxf_import::Options {
        metres_per_unit: millimetres_per_unit.map(|mm| mm / 1000.),
        ..Default::default()
    };
    let drawing = pattern_import::Source::load(path)?.inspect(options)?;
    let place = |entity: &str, handle: &Option<String>, layer: &str| match handle {
        Some(handle) => format!("{entity} {handle} on layer {layer}"),
        None => format!("{entity} on layer {layer}"),
    };
    let mut lost: Vec<String> = (drawing.issues.iter())
        .map(|i| format!("{}: {}", place(&i.entity, &i.handle, &i.layer), i.reason))
        .collect();
    let mut outlines = vec![];
    for (i, p) in drawing.paths.iter().enumerate() {
        let name = place(&p.entity, &p.handle, &p.layer);
        match pattern_import::contour_issue(p) {
            Some(issue) => lost.push(format!("{name}: {issue}")),
            None => outlines.push((i, name, p.points.as_slice())),
        }
    }
    let (chosen, inner) = outermost(&outlines);
    lost.extend(inner);
    if chosen.is_empty() {
        return Err(format!(
            "The DXF has no closed outline to make a piece from. {}",
            lost.join("; ")
        ));
    }
    let edit = pattern_import::prepare(
        empty,
        &drawing,
        &chosen,
        &empty.fabrics[0].id,
        MeshingSettings::default(),
        DVec3::ZERO,
    )?;
    lost.push("Curves become short straight boundaries; sewing and notches are not read".into());
    Ok((edit, "DXF".into(), lost))
}

fn import_apparel(empty: &GarmentTemplate, path: &Path, text: &str) -> Result<Read, String> {
    let file = dxf_aama::read(text, Default::default())?;
    let mut lost: Vec<String> = (file.issues.iter())
        .map(|i| {
            format!(
                "{}: {} × {} on layer {}: {}",
                i.piece, i.count, i.entity, i.layer, i.reason
            )
        })
        .collect();
    // A rule table that cannot be read leaves the pieces in their sample size.
    let rules = grading::rul::beside(path).and_then(|rul| {
        let read = std::fs::read_to_string(&rul)
            .map_err(|e| e.to_string())
            .and_then(|t| grading::rul::read(&t));
        match read {
            Ok(table) => Some(table),
            Err(e) => {
                lost.push(format!("Grade rules in {}: {e}", rul.display()));
                None
            }
        }
    });
    let chosen: Vec<usize> = (0..file.pieces.len()).collect();
    for piece in &file.pieces {
        let converted = dxf_aama::template::convert_with_rules(piece, rules.as_ref())
            .map_err(|e| format!("{}: {e}", piece.name))?;
        lost.extend((converted.notes.iter()).map(|n| format!("{}: {n}", piece.name)));
    }
    let mut edit = dxf_aama::template::prepare_with_rules(
        empty,
        &file,
        &chosen,
        &empty.fabrics[0].id,
        MeshingSettings::default(),
        DVec3::ZERO,
        rules.as_ref(),
    )?;
    if let Some(table) = &rules {
        let ids: Vec<String> = (edit.template.panels.iter())
            .map(|p| p.id.clone())
            .collect();
        grading::dxf::attach(&mut edit.template, &file, &chosen, &ids, table)?;
        edit.garment = edit.template.compile()?;
    }
    lost.push("Sewing is not part of the file: the pieces are not sewn".into());
    Ok((edit, file.dialect.label().into(), lost))
}

/// What the garment has that a print does not hold.
fn not_written(template: &GarmentTemplate) -> Vec<String> {
    let mut lost = vec![];
    let curves: usize = (template.panels.iter())
        .filter_map(|p| p.polygon.as_ref())
        .map(|p| p.curves.len())
        .sum();
    if curves > 0 {
        lost.push(format!(
            "{curves} curved boundaries are written as short straight lines"
        ));
    }
    if !template.seams.is_empty() {
        lost.push(format!(
            "{} seams: a print does not say what is sewn to what",
            template.seams.len()
        ));
    }
    lost.push("Fabric properties and the arrangement in 3D".into());
    if (template.grading.iter())
        .flat_map(|g| &g.groups)
        .any(|g| g.sizes.len() > 1)
    {
        lost.push("The other sizes: a print holds each piece in one size".into());
    }
    lost
}

/// The garment at its true size as a PDF on `paper` (A4 when absent) or as one SVG sheet, by
/// the ending of `output`: the bytes and what they hold.
pub fn print(
    template: &GarmentTemplate,
    output: &Path,
    paper: Option<Paper>,
    size: Option<&str>,
    cover: bool,
) -> Result<(Vec<u8>, PrintReport), String> {
    let (bytes, format, paper, pages) = match extension(output).as_str() {
        "pdf" => {
            let paper = paper.unwrap_or_default();
            let options = PrintOptions {
                cover,
                size: size.map(str::to_owned),
                ..PrintOptions::on(paper)
            };
            let (bytes, summary) = print_pdf::print_pattern_pdf(template, &options)?;
            (bytes, "PDF", Some(paper.key().into()), summary.pages)
        }
        "svg" if paper.is_some() => {
            return Err("An SVG is written as one sheet; choose a paper for a PDF".into());
        }
        "svg" => {
            let svg = export::print_pattern_svg_in(template, size)?;
            (svg.into_bytes(), "SVG", None, 1)
        }
        _ => return Err(format!("{} must end in .pdf or .svg", output.display())),
    };
    let report = PrintReport {
        format: format.into(),
        paper,
        pages,
        not_written: not_written(template),
    };
    Ok((bytes, report))
}

/// The paper with this [`Paper::key`].
pub fn paper(key: &str) -> Result<Paper, String> {
    (Paper::ALL.into_iter())
        .find(|p| p.key().eq_ignore_ascii_case(key))
        .ok_or_else(|| {
            let known: Vec<&str> = Paper::ALL.iter().map(|p| p.key()).collect();
            format!("Unknown paper {key}: use {}", known.join(", "))
        })
}
