mod live;
pub(super) mod sidx;
use super::*;
pub(super) use live::{Window, record};
use roxmltree::{Document, Node};
fn child<'a, 'd>(node: Node<'a, 'd>, name: &str) -> Option<Node<'a, 'd>> {
    node.children().find(|n| n.tag_name().name() == name)
}
fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.ancestors().find_map(|n| n.attribute(name))
}

fn seconds(duration: &str) -> Option<f64> {
    let mut value = duration.strip_prefix("PT")?;
    let mut total = 0.0;
    for (unit, factor) in [('H', 3600.), ('M', 60.), ('S', 1.)] {
        if let Some((prefix, rest)) = value.split_once(unit) {
            total += prefix.parse::<f64>().ok()? * factor;
            value = rest;
        }
    }
    (value.is_empty() && total > 0.0 && total.is_finite()).then_some(total)
}

fn expand(template: &str, rep: Node<'_, '_>, num: u64, time: u64) -> Result<String> {
    let mut out = String::new();
    let mut parts = template.split('$');
    while let Some(literal) = parts.next() {
        out.push_str(literal);
        let Some(token) = parts.next() else { break };
        let (key, width) = if let Some((key, fmt)) = token.split_once("%0") {
            let width = fmt
                .strip_suffix('d')
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|v| *v <= 20)
                .ok_or_else(invalid)?;
            (key, width)
        } else {
            (token, 0)
        };
        match key {
            "" => out.push('$'),
            "Number" => out.push_str(&format!("{num:0width$}")),
            "Time" => out.push_str(&format!("{time:0width$}")),
            "RepresentationID" => out.push_str(rep.attribute("id").ok_or_else(invalid)?),
            "Bandwidth" => out.push_str(rep.attribute("bandwidth").ok_or_else(invalid)?),
            _ => return Err(invalid()),
        }
        if out.len() > 8192 {
            return Err(invalid());
        }
    }
    Ok(out)
}

fn byte_range(value: &str) -> Result<(u64, u64)> {
    let (start, end) = value.split_once('-').ok_or_else(invalid)?;
    let parse = |v: &str| -> Result<u64> {
        if !v.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        v.parse().map_err(|_| invalid())
    };
    let (start, end) = (parse(start)?, parse(end)?);
    (start <= end).then_some((start, end)).ok_or_else(invalid)
}

fn listed(base: &Url, node: Node<'_, '_>, init: bool) -> Result<Part> {
    let (name, range) = if init {
        ("sourceURL", "range")
    } else {
        ("media", "mediaRange")
    };
    let mut part = Part::new(base, node.attribute(name).unwrap_or(""))?;
    part.initialization = init;
    if let Some(s) = node.attribute(range) {
        part.range = Some(byte_range(s)?);
    }
    Ok(part)
}

fn track(url: &Url, rep: Node<'_, '_>, duration: Option<f64>) -> Result<Track> {
    let mut base = url.clone();
    let parents = rep.ancestors().collect::<Vec<_>>();
    for node in parents.iter().rev() {
        if let Some(uri) = child(*node, "BaseURL").and_then(|n| n.text()) {
            base = Part::new(&base, uri)?.url;
        }
    }
    let mut track = Track {
        duration: duration.unwrap_or(0.),
        ..Default::default()
    };
    let templates = parents
        .iter()
        .filter_map(|&p| child(p, "SegmentTemplate"))
        .collect::<Vec<_>>();
    if templates.is_empty() {
        if let Some(list) = parents.iter().find_map(|&p| child(p, "SegmentList")) {
            if let Some(init) = child(list, "Initialization") {
                track.parts.push(listed(&base, init, true)?)
            }
            for n in list
                .children()
                .filter(|n| n.tag_name().name() == "SegmentURL")
            {
                if track.parts.len() >= MAX_PARTS {
                    return Err(invalid());
                }
                track.parts.push(listed(&base, n, false)?);
            }
        } else if parents.iter().any(|&p| child(p, "SegmentBase").is_some()) {
            sidx::configure(url, &base, &parents, &mut track)?;
        } else if base != *url {
            track.parts.push(Part::new(url, base.as_str())?);
        } else {
            return Err(invalid());
        }
        return Ok(track);
    }
    let value = |name: &str| templates.iter().find_map(|t| t.attribute(name));
    let number = |name: &str, default: u64| -> Result<u64> {
        value(name).map_or(Ok(default), |n| n.parse().map_err(|_| invalid()))
    };
    let media = value("media").ok_or_else(invalid)?;
    let mut num = number("startNumber", 1)?;
    let scale = number("timescale", 1)?;
    if scale == 0 {
        return Err(invalid());
    }
    let end = duration.map(|sec| (sec * scale as f64).ceil() as u64);
    if let Some(init) = value("initialization") {
        let mut part = Part::new(&base, &expand(init, rep, num, 0)?)?;
        part.initialization = true;
        track.parts.push(part);
    }
    let timeline = templates.iter().find_map(|t| child(*t, "SegmentTimeline"));
    if timeline.is_some() {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let period = rep
            .ancestors()
            .find(|n| n.has_tag_name("Period"))
            .ok_or_else(invalid)?;
        for field in [
            Some(url.as_str()),
            Some(base.as_str()),
            period.attribute("id"),
            period.attribute("start"),
            rep.attribute("id"),
            attr(rep, "codecs"),
            attr(rep, "mimeType"),
            attr(rep, "contentType"),
            attr(rep, "lang"),
            attr(rep, "height"),
            rep.attribute("bandwidth"),
            value("initialization"),
            Some(media),
            value("presentationTimeOffset"),
        ] {
            hash.update(Sha256::digest(field.unwrap_or_default()));
        }
        for (field, value) in [
            ("width", attr(rep, "width")),
            ("sar", attr(rep, "sar")),
            ("role", role(rep)),
        ] {
            if let Some(value) = value {
                hash.update(field);
                hash.update(Sha256::digest(value));
            }
        }
        if let Some(init) = track.parts.first() {
            hash.update(recovery::reference(init));
        }
        hash.update(scale.to_be_bytes());
        track.dash_identity = Some(hash.finalize().into());
    }
    let mut time = 0u64;
    let mut append = |time: u64, d: u64| -> Result<()> {
        if track.parts.len() >= MAX_PARTS {
            return Err(invalid());
        }
        let mut part = Part::new(&base, &expand(media, rep, num, time)?)?;
        part.timing = Some(Timing {
            start: time,
            end: time.checked_add(d).ok_or_else(invalid)?,
            scale,
        });
        track.parts.push(part);
        num = num.checked_add(1).ok_or_else(invalid)?;
        Ok(())
    };
    if let Some(timeline) = timeline {
        let entries = timeline
            .children()
            .filter(|n| n.tag_name().name() == "S")
            .collect::<Vec<_>>();
        for (i, s) in entries.iter().enumerate() {
            if let Some(t) = s.attribute("t") {
                time = t.parse().map_err(|_| invalid())?
            }
            let d = s
                .attribute("d")
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|n| *n > 0)
                .ok_or_else(invalid)?;
            let repeat = s
                .attribute("r")
                .unwrap_or("0")
                .parse::<i64>()
                .map_err(|_| invalid())?;
            let count = match repeat {
                -1 => entries
                    .get(i + 1)
                    .and_then(|s| s.attribute("t")?.parse().ok())
                    .or(end)
                    .ok_or_else(invalid)?
                    .saturating_sub(time)
                    .div_ceil(d),
                0..=100000 => repeat as u64 + 1,
                _ => return Err(invalid()),
            };
            for _ in 0..count {
                append(time, d)?;
                time = time.checked_add(d).ok_or_else(invalid)?;
            }
        }
    } else {
        let d = number("duration", 0)?;
        if d == 0 {
            return Err(invalid());
        }
        for _ in 0..end.ok_or_else(invalid)?.div_ceil(d) {
            append(time, d)?;
            time = time.checked_add(d).ok_or_else(invalid)?;
        }
    }
    if track.duration == 0. {
        track.duration = track
            .parts
            .iter()
            .filter_map(|p| p.timing)
            .map(Timing::seconds)
            .sum();
    }
    Ok(track)
}

fn document(data: &[u8]) -> Result<Document<'_>> {
    let doc = Document::parse(std::str::from_utf8(data).map_err(|_| invalid())?)
        .map_err(|_| invalid())?;
    let root = doc.root_element();
    if doc.descendants().any(|n| {
        n.tag_name().name() == "ContentProtection"
            || n.attributes().any(|a| a.name() == "default_KID")
    }) {
        return Err(drm());
    }
    if root.tag_name().name() != "MPD"
        || !matches!(root.attribute("type"), None | Some("static" | "dynamic"))
        || root
            .children()
            .filter(|n| n.tag_name().name() == "Period")
            .count()
            != 1
    {
        return Err(invalid());
    }
    Ok(doc)
}

fn kind_of(n: Node<'_, '_>, kind: &str) -> bool {
    n.tag_name().name() == "Representation"
        && (attr(n, "contentType") == Some(kind)
            || attr(n, "mimeType").is_some_and(|value| value.starts_with(kind)))
}

fn role<'a>(rep: Node<'a, '_>) -> Option<&'a str> {
    let set = rep.ancestors().find(|n| n.has_tag_name("AdaptationSet"))?;
    set.children()
        .filter(|n| {
            n.has_tag_name("Role")
                && matches!(
                    n.attribute("schemeIdUri"),
                    None | Some("urn:mpeg:dash:role:2011")
                )
        })
        .filter_map(|n| n.attribute("value"))
        .max_by_key(|value| *value == "main")
}

fn resolution(n: Node<'_, '_>) -> Option<u64> {
    attr(n, "height").and_then(|s| s.parse().ok())
}

pub(super) fn choices(data: &[u8]) -> Result<Choices> {
    let doc = document(data)?;
    let heights = doc
        .descendants()
        .filter(|n| kind_of(*n, "video"))
        .filter_map(resolution)
        .collect();
    Ok(Choices {
        format: "DASH",
        live: doc.root_element().attribute("type") == Some("dynamic"),
        heights,
    })
}

pub(super) fn tracks(url: &Url, data: &[u8], height: Option<u64>) -> Result<Vec<Track>> {
    let doc = document(data)?;
    let root = doc.root_element();
    if root.attribute("type") == Some("dynamic") {
        return Err(Error::Message(
            "Live DASH requires a recording duration.".into(),
        ));
    }
    select(url, root, height)
}

fn select(url: &Url, root: Node<'_, '_>, height: Option<u64>) -> Result<Vec<Track>> {
    let period = child(root, "Period").ok_or_else(invalid)?;
    let duration = period
        .attribute("duration")
        .or_else(|| root.attribute("mediaPresentationDuration"))
        .and_then(seconds);
    let mut tracks = Vec::new();
    for kind in ["video", "audio"] {
        let best = period
            .descendants()
            .filter(|n| kind_of(*n, kind))
            .filter(|n| {
                kind != "video" || height.is_none_or(|max| resolution(*n).is_some_and(|h| h <= max))
            })
            .max_by_key(|n| {
                let priority = match role(*n) {
                    Some("main") => 2,
                    Some(
                        "alternate" | "commentary" | "description" | "supplementary" | "dub"
                        | "sign",
                    ) => 0,
                    _ => 1,
                };
                let bandwidth = n
                    .attribute("bandwidth")
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                (priority, bandwidth)
            });
        if let Some(rep) = best {
            tracks.push(track(url, rep, duration)?)
        } else if kind == "video" && period.descendants().any(|n| kind_of(n, kind)) {
            return Err(Error::Message(
                "No video representation meets the requested height.".into(),
            ));
        }
    }
    if tracks.is_empty() {
        return Err(invalid());
    }
    Ok(tracks)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timeline_with_padding_and_negative_repeat() {
        let url = Url::parse("https://example.test/path/a.mpd").unwrap();
        let t=tracks(&url,br#"<MPD mediaPresentationDuration="PT6S"><Period><BaseURL>media/</BaseURL><AdaptationSet mimeType="video/mp4"><SegmentTemplate initialization="init-$RepresentationID$" media="$Number%03d$-$Time$"><SegmentTimeline><S d="2" r="-1"/></SegmentTimeline></SegmentTemplate><Representation id="x"/></AdaptationSet></Period></MPD>"#,None).unwrap();
        assert_eq!(t[0].parts.len(), 4);
        assert_eq!(t[0].parts[3].url.path(), "/path/media/003-4");
    }
    #[test]
    fn protected_dash_refused_before_parsing_tracks() {
        let url = Url::parse("https://example.test/a.mpd").unwrap();
        assert!(
            tracks(&url, b"<MPD><ContentProtection/></MPD>", None)
                .err()
                .unwrap()
                .to_string()
                .contains("DRM")
        );
    }
}

#[test]
fn input_smoke_dash_timeline() {
    for i in 1..=256 {
        let duration = 1 + (i * 23) % 29;
        let repeat = (i * 7) % 23;
        check_generated(i, duration, repeat);
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
pub(super) fn check_generated(i: usize, duration: usize, repeat: usize) {
    let url = Url::parse("https://media.example.test/demo.mpd").unwrap();
    let raw = format!(
        r#"<MPD><Period><AdaptationSet mimeType="video/mp4"><SegmentTemplate media="$Number$-$Time$"><SegmentTimeline><S t="{i}" d="{duration}" r="{repeat}"/></SegmentTimeline></SegmentTemplate><Representation id="x"/></AdaptationSet></Period></MPD>"#
    );
    let tracks = tracks(&url, raw.as_bytes(), None).unwrap();
    assert_eq!(tracks[0].parts.len(), repeat + 1);
    for (index, part) in tracks[0].parts.iter().enumerate() {
        assert_eq!(
            part.url.path(),
            format!("/{}-{}", index + 1, i + index * duration)
        );
    }
}

#[test]
fn height_cap_does_not_silently_switch_to_audio_only() {
    let url = Url::parse("https://example.test/view.mpd").unwrap();
    let data=br#"<MPD><Period>
    <AdaptationSet contentType="audio"><Representation><BaseURL>audio.mp4</BaseURL></Representation></AdaptationSet>
    <AdaptationSet contentType="video" height="720"><Representation><BaseURL>video.mp4</BaseURL></Representation></AdaptationSet>
    </Period></MPD>"#;
    assert_eq!(choices(data).unwrap().heights, [720]);
    assert!(
        matches!(tracks(&url,data,Some(480)),Err(Error::Message(text)) if text.contains("requested height"))
    );
}

#[test]
fn main_role_precedes_commentary_and_live_changes_break_continuity() {
    let url = Url::parse("https://example.test/a.mpd").unwrap();
    let manifest = r#"<MPD><Period>
        <AdaptationSet contentType="audio"><Role value="commentary"/>
            <Representation bandwidth="900000"><BaseURL>commentary.mp4</BaseURL></Representation>
        </AdaptationSet>
        <AdaptationSet contentType="audio" lang="en"><Role schemeIdUri="urn:mpeg:dash:role:2011" value="main"/>
            <Representation bandwidth="128000"><BaseURL>main.mp4</BaseURL></Representation>
        </AdaptationSet>
        <AdaptationSet contentType="video" width="1280" height="720" sar="1:1">
            <SegmentTemplate media="$Number$.m4s"><SegmentTimeline><S d="1"/></SegmentTimeline></SegmentTemplate>
            <Representation id="v"/>
        </AdaptationSet>
        </Period></MPD>"#;
    let selected = tracks(&url, manifest.as_bytes(), None).unwrap();
    assert_eq!(selected[1].parts[0].url.path(), "/main.mp4");
    for changed in [
        manifest.replace("1280", "960"),
        manifest.replace("1:1", "4:3"),
        manifest.replace(
            "<SegmentTemplate",
            r#"<Role value="alternate"/><SegmentTemplate"#,
        ),
    ] {
        assert_ne!(
            selected[0].dash_identity,
            tracks(&url, changed.as_bytes(), None).unwrap()[0].dash_identity
        );
    }
}
