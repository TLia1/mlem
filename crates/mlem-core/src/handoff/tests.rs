use super::record::{self, Output};
use super::variable::{NON_VOLATILE, Problem, SIZE};
use super::*;

const LOGO: [u8; 32] = [7; 32];
const THEME_PICTURE: [u8; 32] = [9; 32];

fn variable(picture: Option<Placed>) -> Variable {
    Variable { drew: true, mode: (1280, 800), colour: Rgb(0x1e, 0x1e, 0x2e), picture }
}

fn placed(source: PictureSource, sha256: [u8; 32]) -> Placed {
    Placed { source, rect: Rect { x: 540, y: 300, width: 200, height: 100 }, sha256 }
}

fn facts<'a>(variable: Option<Variable>, bundled: &'a [([u8; 32], (u32, u32))]) -> Facts<'a> {
    Facts {
        variable: variable.map(Ok),
        bgrt: Some(Bgrt { displayed: true, turned: false, x: 10, y: 20 }),
        bgrt_image: Some((LOGO, (200, 100))),
        bundled,
        lit: Some((1280, 800)),
        believe_catnip: true,
        firmware_logo: true,
        colour: Rgb(1, 2, 3),
    }
}

#[test]
fn the_variable_round_trips() {
    for picture in
        [None, Some(placed(PictureSource::FirmwareLogo, LOGO)), Some(placed(PictureSource::Theme, THEME_PICTURE))]
    {
        let variable = variable(picture);
        let bytes = variable.to_bytes();
        assert_eq!(bytes.len(), SIZE);
        assert_eq!(Variable::parse(6, &bytes), Ok(variable));
    }
    // The layout of docs/design/handoff.md, field by field.
    let bytes = variable(Some(placed(PictureSource::Theme, THEME_PICTURE))).to_bytes();
    assert_eq!(&bytes[..24], &[1, 0, 0, 0, 3, 0, 0, 0, 0, 5, 0, 0, 0x20, 3, 0, 0, 0x2e, 0x1e, 0x1e, 0, 2, 0, 0, 0]);
    assert_eq!(&bytes[24..40], &[28, 2, 0, 0, 44, 1, 0, 0, 200, 0, 0, 0, 100, 0, 0, 0]);
}

#[test]
fn a_wrong_variable_is_refused() {
    let good = variable(Some(placed(PictureSource::Theme, THEME_PICTURE))).to_bytes();
    assert_eq!(Variable::parse(6, &good[..71]), Err(Problem::Size(71)));
    assert_eq!(Variable::parse(6, &[good.as_slice(), &[0]].concat()), Err(Problem::Size(73)));
    assert_eq!(Variable::parse(6 | NON_VOLATILE, &good), Err(Problem::NonVolatile));
    let mut bytes = good;
    bytes[0] = 2;
    assert_eq!(Variable::parse(6, &bytes), Err(Problem::Version(2)));
    let mut bytes = good;
    bytes[20] = 3;
    assert_eq!(Variable::parse(6, &bytes), Err(Problem::Source(3)));
    let mut bytes = good;
    bytes[24..28].copy_from_slice(&1100u32.to_le_bytes());
    assert!(matches!(Variable::parse(6, &bytes), Err(Problem::Outside(_))));
    let mut bytes = good;
    bytes[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(Variable::parse(6, &bytes), Err(Problem::Outside(_))), "no overflow");
    let mut bytes = good;
    bytes[8..12].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(Variable::parse(6, &bytes), Err(Problem::NoMode));
    // Without the picture's flag, the rest is not read.
    let mut bytes = good;
    bytes[4] = 1;
    bytes[20] = 77;
    assert_eq!(Variable::parse(6, &bytes).unwrap().picture, None);
}

#[test]
fn catnip_first_then_the_firmware_then_the_theme() {
    let bundled = [(THEME_PICTURE, (200, 100))];
    let (bridge, doubts) = decide(&facts(Some(variable(Some(placed(PictureSource::Theme, THEME_PICTURE)))), &bundled));
    assert_eq!(bridge.source, Source::Catnip);
    assert_eq!(bridge.colour, Rgb(0x1e, 0x1e, 0x2e));
    assert_eq!(
        bridge.picture,
        Some((PictureRef::Bundle(THEME_PICTURE), Rect { x: 540, y: 300, width: 200, height: 100 }))
    );
    assert!(doubts.is_empty(), "{doubts:?}");

    let (bridge, _) = decide(&facts(Some(variable(Some(placed(PictureSource::FirmwareLogo, LOGO)))), &[]));
    assert_eq!((bridge.source, bridge.picture.map(|(picture, _)| picture)), (Source::Catnip, Some(PictureRef::Bgrt)));

    // Without the variable: the BGRT, black, the logo at its offsets.
    let (bridge, doubts) = decide(&facts(None, &[]));
    assert_eq!(
        bridge,
        Bridge {
            source: Source::Firmware,
            colour: Rgb(0, 0, 0),
            mode: Some((1280, 800)),
            picture: Some((PictureRef::Bgrt, Rect { x: 10, y: 20, width: 200, height: 100 })),
        }
    );
    assert!(doubts.is_empty(), "{doubts:?}");

    // Without either: the theme's colour.
    let mut nothing = facts(None, &[]);
    nothing.bgrt = None;
    let (bridge, doubts) = decide(&nothing);
    assert_eq!(bridge, Bridge::colour(Rgb(1, 2, 3)));
    assert_eq!(doubts, ["the firmware has no BGRT"]);
}

#[test]
fn a_picture_mlem_lacks_leaves_the_colour() {
    // catnip-mismatch: Catnip's picture is not in the bundle.
    let (bridge, doubts) = decide(&facts(Some(variable(Some(placed(PictureSource::Theme, THEME_PICTURE)))), &[]));
    assert_eq!((bridge.source, bridge.colour, bridge.picture), (Source::Catnip, Rgb(0x1e, 0x1e, 0x2e), None));
    assert!(doubts[0].contains("not in the bundle"), "{doubts:?}");
    // In the bundle at another size.
    let bundled = [(THEME_PICTURE, (100, 100))];
    let (bridge, _) = decide(&facts(Some(variable(Some(placed(PictureSource::Theme, THEME_PICTURE)))), &bundled));
    assert_eq!(bridge.picture, None);
    // The firmware's logo, and another BGRT image.
    let (bridge, doubts) = decide(&facts(Some(variable(Some(placed(PictureSource::FirmwareLogo, [1; 32])))), &[]));
    assert_eq!((bridge.source, bridge.picture), (Source::Catnip, None));
    assert!(doubts[0].contains("BGRT"));
}

#[test]
fn a_variable_about_another_mode_is_passed_over() {
    let mut facts = facts(Some(variable(None)), &[]);
    facts.lit = Some((1920, 1080));
    let (bridge, doubts) = decide(&facts);
    assert_eq!(bridge.source, Source::Firmware);
    assert!(doubts[0].contains("1280x800"), "{doubts:?}");
    // Nothing lit: the variable says which mode to keep.
    facts.lit = None;
    assert_eq!(decide(&facts).0.source, Source::Catnip);
    // Not believed at all.
    facts.believe_catnip = false;
    assert_eq!(decide(&facts).0.source, Source::Firmware);
    // The BGRT's status says the logo is gone, as on the laptop.
    facts.bgrt = Some(Bgrt { displayed: false, turned: false, x: 0, y: 0 });
    assert_eq!(decide(&facts).0.source, Source::Theme);
    facts.variable = Some(Err(Problem::Size(3)));
    facts.believe_catnip = true;
    let (bridge, doubts) = decide(&facts);
    assert_eq!(bridge.source, Source::Theme);
    assert_eq!(doubts.len(), 2);
}

#[test]
fn the_picture_is_centred_on_another_mode() {
    let rect = Rect { x: 10, y: 20, width: 200, height: 100 };
    let bridge = Bridge {
        source: Source::Firmware,
        colour: Rgb(0, 0, 0),
        mode: Some((1280, 800)),
        picture: Some((PictureRef::Bgrt, rect)),
    };
    assert_eq!(bridge.place((1280, 800)), Some((PictureRef::Bgrt, rect)));
    assert_eq!(bridge.place((1920, 1080)), Some((PictureRef::Bgrt, Rect { x: 860, y: 490, width: 200, height: 100 })));
    assert_eq!(bridge.place((100, 100)), None);
    assert_eq!(Bridge::colour(Rgb(0, 0, 0)).place((1280, 800)), None);
}

#[test]
fn the_formula() {
    assert_eq!(blend(200, 255, 10), 200);
    assert_eq!(blend(200, 0, 10), 10);
    // (200 × 128 + 10 × 127 + 127) / 255 = 105.87…
    assert_eq!(blend(200, 128, 10), 105);
    assert_eq!(blend(255, 1, 0), 1);
    for (picture, alpha, colour) in [(0, 0, 0), (255, 255, 255), (13, 77, 201)] {
        let exact = (f64::from(picture) * f64::from(alpha) + f64::from(colour) * f64::from(255 - alpha)) / 255.0;
        assert!((f64::from(blend(picture, alpha, colour)) - exact).abs() <= 0.5);
    }
}

#[test]
fn paints_the_colour_and_the_picture() {
    // Red at full alpha, then white at half, on a dark blue, in a frame with padding.
    let picture = Picture::new(2, 1, vec![255, 0, 0, 255, 255, 255, 255, 128]).unwrap();
    let (width, height, pitch) = (4, 2, 4 * 4 + 8);
    let mut frame = vec![0xaa; pitch * height];
    paint(Rgb(0, 0, 40), Some((&picture, (1, 1))), &mut frame, width as u32, height as u32, pitch);
    let pixel = |x: usize, y: usize| &frame[y * pitch + x * 4..y * pitch + x * 4 + 4];
    assert_eq!(pixel(0, 0), [40, 0, 0, 0]);
    assert_eq!(pixel(1, 1), [0, 0, 255, 0]);
    assert_eq!(pixel(2, 1), [blend(255, 128, 40), 128, 128, 0]);
    assert_eq!(pixel(3, 1), [40, 0, 0, 0]);
    assert!(frame.chunks(pitch).all(|row| row[16..].iter().all(|byte| *byte == 0xaa)), "the padding is left");
    // Cut at the frame's edge.
    paint(Rgb(0, 0, 0), Some((&picture, (3, 1))), &mut frame, 4, 2, pitch);
    assert_eq!(rgb(Rgb(9, 8, 7), None, 1, 1), [9, 8, 7]);
}

#[test]
fn the_record() {
    let bridge = Bridge {
        source: Source::Catnip,
        colour: Rgb(0x1e, 0x1e, 0x2e),
        mode: Some((1280, 800)),
        picture: Some((PictureRef::Bundle(THEME_PICTURE), Rect { x: 540, y: 300, width: 200, height: 100 })),
    };
    let text = record::to_toml(&[
        Output { connector: "Virtual-1".to_owned(), mode: (1280, 800), frame: Some(record::frame_file(1)), bridge },
        Output { connector: "HDMI-A-1".to_owned(), mode: (100, 100), frame: None, bridge },
    ]);
    assert!(text.contains(
        "[[outputs]]\nconnector = \"Virtual-1\"\nmode = [1280, 800]\nframe = \"frame-1.xrgb\"\nbridge = \"catnip\"\n\
         color = \"#1e1e2e\"\npicture = [540, 300, 200, 100]\n"
    ), "{text}");
    assert!(
        text.ends_with("connector = \"HDMI-A-1\"\nmode = [100, 100]\nbridge = \"catnip\"\ncolor = \"#1e1e2e\"\n"),
        "{text}"
    );
    let (table, errors) = toml::de::DeTable::parse_recoverable(&text);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(table.get_ref().contains_key("version"));
    assert!(record::is_record_file("frame-3.xrgb") && record::is_record_file("handoff.toml"));
    assert!(!record::is_record_file("control.sock"));
}
