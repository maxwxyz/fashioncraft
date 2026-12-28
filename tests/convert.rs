//! `cloth-template import` and `print`: patterns from DXF and SVG files to a template and from a
//! template to a print, through the command itself.
use fashioncraft::garment::{
    GarmentTemplate,
    grading::{Grading, Size, SizeGroup},
    markings::polyline_length,
};
use glam::DVec2;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cloth-template"))
        .args(args)
        .output()
        .unwrap()
}

fn report(args: &[&str]) -> Value {
    let out = run(args);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{error}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn refused(args: &[&str]) -> String {
    let out = run(args);
    assert!(!out.status.success(), "{args:?} was accepted");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A folder of its own for one test, and paths in it.
struct Folder(tempfile::TempDir);
impl Folder {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn file(&self, name: &str) -> String {
        self.0.path().join(name).to_string_lossy().into_owned()
    }
}

fn tshirt() -> String {
    let path: PathBuf =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/templates/tshirt.json");
    path.to_string_lossy().into_owned()
}

fn load(path: &str) -> GarmentTemplate {
    GarmentTemplate::load(Path::new(path)).unwrap()
}

fn area(points: &[DVec2]) -> f64 {
    let n = points.len();
    let twice: f64 = (0..n)
        .map(|i| points[i].perp_dot(points[(i + 1) % n]))
        .sum();
    twice.abs() * 0.5
}

/// The area (m²) of each piece and the lengths (m) of its boundaries, shortest first.
fn measured(t: &GarmentTemplate) -> Vec<(f64, Vec<f64>)> {
    (t.panels.iter())
        .map(|p| {
            let q = p.polygon.as_ref().unwrap();
            let mut lengths: Vec<f64> = (0..q.edges.len())
                .map(|i| polyline_length(&q.edge_points(i).unwrap()))
                .collect();
            lengths.sort_by(f64::total_cmp);
            (area(&q.outer_points().unwrap()), lengths)
        })
        .collect()
}

/// The same pieces: every boundary to 0.1 mm, and the area to 0.1 mm along the perimeter.
fn assert_same(a: &GarmentTemplate, b: &GarmentTemplate) {
    let (a, b) = (measured(a), measured(b));
    assert_eq!(a.len(), b.len());
    for ((area_a, a), (area_b, b)) in a.iter().zip(&b) {
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(b) {
            assert!((a - b).abs() < 1e-4, "{a} m is not {b} m");
        }
        let tolerance = 1e-4 * a.iter().sum::<f64>();
        assert!((area_a - area_b).abs() < tolerance, "{area_a} {area_b}");
    }
}

fn assert_listed(report: &Value, key: &str, text: &str) {
    let list = report[key].as_array().unwrap();
    assert!(
        list.iter().any(|v| v.as_str().unwrap().contains(text)),
        "{text:?} is not in {list:?}"
    );
}

#[test]
fn the_tshirt_goes_through_apparel_dxf_and_back() {
    let folder = Folder::new();
    let (dxf, json) = (folder.file("shirt.dxf"), folder.file("read.json"));
    for (dialect, units) in [("aama", "mm"), ("astm", "in")] {
        let out = run(&[
            "dxf-export",
            &tshirt(),
            &dxf,
            "--dialect",
            dialect,
            "--units",
            units,
        ]);
        assert!(out.status.success());
        let report = report(&["import", &dxf, &json]);
        let read = load(&json);
        assert_same(&load(&tshirt()), &read);
        assert_eq!(read.name, "shirt");
        assert!(read.seams.is_empty());
        assert_eq!(report["pieces"].as_array().unwrap().len(), 2);
        assert_listed(&report, "not_imported", "not sewn");
    }
}

#[test]
fn a_printed_svg_holds_the_outlines_at_their_size() {
    let folder = Folder::new();
    let (print, plain) = (folder.file("print.svg"), folder.file("plain.svg"));
    let json = folder.file("read.json");
    let written = report(&["print", &tshirt(), &print]);
    assert_eq!(written["format"], "SVG");
    assert_eq!(written["pages"], 1);
    assert_listed(&written, "not_written", "seams");

    // The sheet has labels and a ruler, which the SVG reader refuses. Its sewing outlines
    // alone, side by side, are a drawing it reads.
    refused(&["import", &print, &json]);
    let sheet = std::fs::read_to_string(&print).unwrap();
    let mut paths = String::new();
    for (i, rest) in (sheet
        .split("<path data-role=\"sewing-outline\" d=\"")
        .skip(1))
    .enumerate()
    {
        let d = rest.split('"').next().unwrap();
        paths += &format!(
            "<g transform=\"translate({} 0)\"><path d=\"{d}\"/></g>",
            i * 1500
        );
    }
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"3000mm\" height=\"1000mm\" \
         viewBox=\"0 0 3000 1000\">{paths}</svg>"
    );
    std::fs::write(&plain, svg).unwrap();
    report(&["import", &plain, &json]);
    assert_same(&load(&tshirt()), &load(&json));
}

#[test]
fn a_pdf_is_tiled_on_the_paper_asked_for() {
    let folder = Folder::new();
    let (shirt, pdf, svg) = (tshirt(), folder.file("shirt.pdf"), folder.file("shirt.svg"));
    let pages = |options: &[&str]| {
        let args = [&["print", shirt.as_str(), pdf.as_str()], options].concat();
        let report = report(&args);
        assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF-"));
        report["pages"].as_u64().unwrap()
    };
    let a4 = pages(&[]);
    assert_eq!(pages(&["--paper", "a4", "--no-cover"]), a4 - 1);
    assert!(pages(&["--paper", "A3"]) < a4);
    assert_eq!(pages(&["--paper", "sheet", "--no-cover"]), 1);

    let error = refused(&["print", &shirt, &pdf, "--paper", "a7"]);
    assert!(error.contains("roll36"), "{error}");
    refused(&["print", &shirt, &svg, "--paper", "a4"]);
    assert!(!Path::new(&svg).exists());
    refused(&["print", &shirt, &folder.file("shirt.png")]);
}

#[test]
fn a_size_is_printed_by_its_name() {
    let folder = Folder::new();
    let (graded, svg) = (folder.file("graded.json"), folder.file("m.svg"));
    let size = |id: &str| Size {
        id: id.into(),
        name: id.to_uppercase(),
        hidden: false,
    };
    let mut t = load(&tshirt());
    t.grading = Some(Grading {
        groups: vec![SizeGroup {
            id: "all".into(),
            name: "All".into(),
            sizes: ["s", "m"].map(size).into(),
            base: "s".into(),
            active: None,
        }],
        panel_groups: Default::default(),
        panels: Default::default(),
        graphics: Default::default(),
        measurements: vec![],
    });
    t.save(Path::new(&graded)).unwrap();
    let written = report(&["print", &graded, &svg, "--size", "M"]);
    assert!(std::fs::read_to_string(&svg).unwrap().contains("Size M"));
    assert_listed(&written, "not_written", "other sizes");
    assert!(refused(&["print", &graded, &svg, "--size", "XL"]).contains("XL"));
}

#[test]
fn outlines_inside_others_are_listed_and_not_guessed_at() {
    let folder = Folder::new();
    let (svg, json) = (folder.file("a.svg"), folder.file("a.json"));
    let drawing = r#"<svg xmlns="http://www.w3.org/2000/svg" width="400mm" height="200mm" viewBox="0 0 400 200">
        <rect id="front" x="10" y="10" width="150" height="120"/>
        <rect id="window" x="50" y="50" width="20" height="20"/>
        <rect id="back" x="200" y="10" width="150" height="120"/></svg>"#;
    std::fs::write(&svg, drawing).unwrap();
    let report = report(&["import", &svg, &json]);
    assert_eq!(report["pieces"].as_array().unwrap().len(), 2);
    assert_listed(&report, "not_imported", "window lies inside front");
}

#[test]
fn a_generic_dxf_takes_a_scale_and_lists_open_lines() {
    let folder = Folder::new();
    let (dxf, json) = (folder.file("a.dxf"), folder.file("a.json"));
    let mut text = String::from("0\nSECTION\n2\nENTITIES\n");
    text += "0\nLWPOLYLINE\n8\nCUT\n90\n4\n70\n1\n";
    for (x, y) in [(0, 0), (20, 0), (20, 30), (0, 30)] {
        text += &format!("10\n{x}\n20\n{y}\n");
    }
    text += "0\nLINE\n8\nNOTES\n10\n30\n20\n0\n11\n40\n21\n5\n0\nENDSEC\n0\nEOF\n";
    std::fs::write(&dxf, text).unwrap();
    // Without units there is no size to read it in.
    refused(&["import", &dxf, &json]);
    assert!(!Path::new(&json).exists());
    let report = report(&["import", &dxf, &json, "--mm-per-unit", "10"]);
    for (k, mm) in [(0, 200.), (1, 300.)] {
        let size = report["pieces"][0]["size_mm"][k].as_f64().unwrap();
        assert!((size - mm).abs() < 1e-6, "{size}");
    }
    assert_listed(&report, "not_imported", "NOTES");
}

#[test]
fn other_files_are_refused() {
    let folder = Folder::new();
    let json = folder.file("a.json");
    let error = refused(&["import", &folder.file("a.pdf"), &json]);
    assert!(error.contains("PDF patterns are not read yet"), "{error}");
    refused(&["import", &folder.file("missing.dxf"), &json]);
    assert!(!Path::new(&json).exists());
}
