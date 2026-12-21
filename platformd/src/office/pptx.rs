use roxmltree::Node;
use serde_json::Value;

use super::archive::{
    child_text, content_types_xml, parse_xml, read_zip, relationships_xml, write_zip,
    xml_escape_text,
};
use super::shared::{invalid_args, invalid_document, OfficeResult};

// ─────────────────────────── PPTX ───────────────────────────

#[derive(Clone, Debug, Default)]
pub(crate) struct Slide {
    pub(crate) index: usize,
    pub(crate) title: String,
    pub(crate) paragraphs: Vec<String>,
}

pub(crate) fn parse_pptx(bytes: &[u8]) -> OfficeResult<Vec<Slide>> {
    let zip = read_zip(bytes)?;
    let mut slide_parts: Vec<(usize, String)> = zip
        .keys()
        .filter_map(|name| {
            let rest = name.strip_prefix("ppt/slides/slide")?;
            let number = rest.strip_suffix(".xml")?.parse::<usize>().ok()?;
            Some((number, name.clone()))
        })
        .collect();
    slide_parts.sort_by_key(|(number, _)| *number);
    if slide_parts.is_empty() {
        return Err(invalid_document("PPTX 中没有幻灯片"));
    }
    let mut slides = Vec::new();
    for (number, part) in slide_parts {
        let data = &zip[&part];
        let doc = parse_xml(data, &part)?;
        let mut paragraphs = Vec::new();
        for paragraph in doc
            .descendants()
            .filter(|node| node.is_element() && node.tag_name().name() == "p")
        {
            let mut text = String::new();
            for node in paragraph.descendants().filter(Node::is_element) {
                if node.tag_name().name() == "t" {
                    text.push_str(&child_text(node));
                }
            }
            let text = text.trim().to_string();
            if !text.is_empty() {
                paragraphs.push(text);
            }
        }
        let title = paragraphs.first().cloned().unwrap_or_default();
        slides.push(Slide {
            index: number,
            title,
            paragraphs,
        });
    }
    slides.sort_by_key(|slide| slide.index);
    Ok(slides)
}

pub(crate) fn pptx_text(slides: &[Slide]) -> String {
    let mut out = Vec::new();
    for slide in slides {
        out.push(format!("## Slide {}\n{}", slide.index, slide.paragraphs.join("\n")));
    }
    out.join("\n\n")
}

pub(crate) fn pptx_markdown(slides: &[Slide]) -> String {
    let mut out = Vec::new();
    for slide in slides {
        out.push(format!("## Slide {}: {}", slide.index, slide.title));
        for paragraph in slide.paragraphs.iter().skip(1) {
            out.push(format!("- {paragraph}"));
        }
    }
    out.join("\n\n")
}

pub(crate) fn build_pptx(content: &Value) -> OfficeResult<Vec<u8>> {
    let object = content
        .as_object()
        .ok_or_else(|| invalid_args("content 必须是对象"))?;
    let slides = object
        .get("slides")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_args("pptx content 缺少 slides 数组"))?;
    if slides.is_empty() || slides.len() > 200 {
        return Err(invalid_args("slides 数量应为 1–200"));
    }
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut presentation_slides = String::new();
    let mut presentation_rels = vec![(
        "rId1".to_string(),
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster"
            .to_string(),
        "slideMasters/slideMaster1.xml".to_string(),
    )];
    let mut content_overrides: Vec<(String, String)> = vec![
        (
            "/ppt/presentation.xml".to_string(),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"
                .to_string(),
        ),
        (
            "/ppt/slideMasters/slideMaster1.xml".to_string(),
            "application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml".to_string(),
        ),
        (
            "/ppt/slideLayouts/slideLayout1.xml".to_string(),
            "application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml".to_string(),
        ),
        (
            "/ppt/theme/theme1.xml".to_string(),
            "application/vnd.openxmlformats-officedocument.theme+xml".to_string(),
        ),
    ];
    for (index, slide) in slides.iter().enumerate() {
        let slide_obj = slide
            .as_object()
            .ok_or_else(|| invalid_args(format!("slides[{index}] 必须是对象")))?;
        let title = slide_obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let text = slide_obj
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut paragraphs: Vec<String> = Vec::new();
        if !title.trim().is_empty() {
            paragraphs.push(title.clone());
        }
        for line in text.split('\n') {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                paragraphs.push(trimmed.to_string());
            }
        }
        let slide_number = index + 1;
        let part = format!("ppt/slides/slide{slide_number}.xml");
        let slide_xml = pptx_slide_xml(&paragraphs);
        entries.push((part.clone(), slide_xml.into_bytes()));
        entries.push((
            format!("ppt/slides/_rels/slide{slide_number}.xml.rels"),
            relationships_xml(&[(
                "rId1",
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout",
                "../slideLayouts/slideLayout1.xml",
            )])
            .into_bytes(),
        ));
        let rel_id = format!("rId{}", slide_number + 1);
        presentation_rels.push((
            rel_id.clone(),
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide"
                .to_string(),
            format!("slides/slide{slide_number}.xml"),
        ));
        presentation_slides.push_str(&format!(
            "<p:sldId id=\"{}\" r:id=\"{rel_id}\"/>",
            255 + slide_number
        ));
        content_overrides.push((
            format!("/{part}"),
            "application/vnd.openxmlformats-officedocument.presentationml.slide+xml".to_string(),
        ));
    }
    let presentation_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
         <p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst>\
         <p:sldIdLst>{presentation_slides}</p:sldIdLst>\
         <p:sldSz cx=\"9144000\" cy=\"6858000\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/>\
         </p:presentation>"
    );
    let presentation_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{}</Relationships>",
        presentation_rels
            .iter()
            .map(|(id, kind, target)| format!(
                "<Relationship Id=\"{id}\" Type=\"{kind}\" Target=\"{target}\"/>"
            ))
            .collect::<String>()
    );
    let slide_master_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
         <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
         <p:grpSpPr/></p:spTree></p:cSld>\
         <p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" \
         accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" \
         accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
         <p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst>\
         </p:sldMaster>"
        .to_string();
    let slide_master_rels = relationships_xml(&[
        (
            "rId1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout",
            "../slideLayouts/slideLayout1.xml",
        ),
        (
            "rId2",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme",
            "../theme/theme1.xml",
        ),
    ]);
    let slide_layout_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
         type=\"blank\" preserve=\"1\"><p:cSld name=\"Blank\"><p:spTree>\
         <p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
         <p:grpSpPr/></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>\
         </p:sldLayout>"
        .to_string();
    let slide_layout_rels = relationships_xml(&[(
        "rId1",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster",
        "../slideMasters/slideMaster1.xml",
    )]);
    let theme_xml = pptx_theme_xml();
    let mut all_entries = vec![
        ("[Content_Types].xml".to_string(), content_types_xml(&content_overrides.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect::<Vec<_>>()).into_bytes()),
        ("_rels/.rels".to_string(), relationships_xml(&[(
            "rId1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
            "ppt/presentation.xml",
        )]).into_bytes()),
        ("ppt/presentation.xml".to_string(), presentation_xml.into_bytes()),
        ("ppt/_rels/presentation.xml.rels".to_string(), presentation_rels_xml.into_bytes()),
        ("ppt/slideMasters/slideMaster1.xml".to_string(), slide_master_xml.into_bytes()),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels".to_string(), slide_master_rels.into_bytes()),
        ("ppt/slideLayouts/slideLayout1.xml".to_string(), slide_layout_xml.into_bytes()),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels".to_string(), slide_layout_rels.into_bytes()),
        ("ppt/theme/theme1.xml".to_string(), theme_xml.into_bytes()),
    ];
    all_entries.extend(entries);
    write_zip(&all_entries)
}

fn pptx_slide_xml(paragraphs: &[String]) -> String {
    let mut shapes = String::new();
    let (title, body) = match paragraphs.first() {
        Some(title) if paragraphs.len() > 1 || !title.is_empty() => (title.as_str(), &paragraphs[1..]),
        _ => ("", paragraphs),
    };
    if !title.is_empty() {
        shapes.push_str(&pptx_text_shape_xml(2, "Title 1", title, 300000, 200000, 7000000, 1000000, 2800));
    }
    if !body.is_empty() {
        shapes.push_str(&pptx_text_shape_xml(
            3,
            "Content 2",
            &body.join("\n"),
            300000,
            1500000,
            7000000,
            4000000,
            1800,
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
         <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
         <p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/>\
         <a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>\
         {shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
    )
}

fn pptx_text_shape_xml(
    id: u32,
    name: &str,
    text: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    font_size: i64,
) -> String {
    let mut paragraphs = String::new();
    for line in text.split('\n') {
        paragraphs.push_str(&format!(
            "<a:p><a:r><a:rPr lang=\"zh-CN\" sz=\"{font_size}\"/><a:t>{}</a:t></a:r></a:p>",
            xml_escape_text(line)
        ));
    }
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name}\"/>\
         <p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr/></p:nvSpPr>\
         <p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
         <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr>\
         <p:txBody><a:bodyPr/><a:lstStyle/>{paragraphs}</p:txBody></p:sp>"
    )
}

fn pptx_theme_xml() -> String {
    let mut colors = String::new();
    for (name, value) in [
        ("dk1", "000000"),
        ("lt1", "FFFFFF"),
        ("dk2", "1F497D"),
        ("lt2", "EEECE1"),
        ("accent1", "4F81BD"),
        ("accent2", "C0504D"),
        ("accent3", "9BBB59"),
        ("accent4", "8064A2"),
        ("accent5", "4BACC6"),
        ("accent6", "F79646"),
        ("hlink", "0000FF"),
        ("folHlink", "800080"),
    ] {
        colors.push_str(&format!(
            "<a:{name}><a:srgbClr val=\"{value}\"/></a:{name}>"
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Office Theme\">\
         <a:themeElements>\
         <a:clrScheme name=\"Office\">{colors}</a:clrScheme>\
         <a:fontScheme name=\"Office\">\
         <a:majorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont>\
         <a:minorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont>\
         </a:fontScheme>\
         <a:fmtScheme name=\"Office\">\
         <a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst>\
         <a:lnStyleLst><a:ln w=\"6350\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>\
         <a:ln w=\"12700\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>\
         <a:ln w=\"19050\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst>\
         <a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle>\
         <a:effectStyle><a:effectLst/></a:effectStyle>\
         <a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>\
         <a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst>\
         </a:fmtScheme></a:themeElements></a:theme>"
    )
}

pub(crate) fn apply_pptx_ops(slides: &mut Vec<Slide>, ops: &[Value]) -> OfficeResult<()> {
    for (index, op) in ops.iter().enumerate() {
        let obj = op
            .as_object()
            .ok_or_else(|| invalid_args(format!("operations[{index}] 必须是对象")))?;
        let op_type = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_args(format!("operations[{index}] 缺少 type")))?;
        match op_type {
            "set_slide_text" => {
                let slide_number = obj
                    .get("slide")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid_args("set_slide_text 需要 slide 序号"))? as usize;
                let position = slides
                    .iter()
                    .position(|slide| slide.index == slide_number)
                    .or_else(|| {
                        if slide_number >= 1 && slide_number <= slides.len() {
                            Some(slide_number - 1)
                        } else {
                            None
                        }
                    })
                    .ok_or_else(|| invalid_args("slide 序号超出范围"))?;
                let slide = &mut slides[position];
                let mut paragraphs = Vec::new();
                if let Some(title) = obj.get("title").and_then(Value::as_str) {
                    slide.title = title.to_string();
                }
                if !slide.title.is_empty() {
                    paragraphs.push(slide.title.clone());
                }
                if let Some(text) = obj.get("text").and_then(Value::as_str) {
                    for line in text.split('\n') {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            paragraphs.push(trimmed.to_string());
                        }
                    }
                } else {
                    paragraphs.extend(slide.paragraphs.iter().skip(1).cloned());
                }
                slide.paragraphs = paragraphs;
            }
            other => return Err(invalid_args(format!("不支持的 pptx 操作: {other}"))),
        }
    }
    Ok(())
}
