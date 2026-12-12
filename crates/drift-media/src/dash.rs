use crate::segments::{self, Manifest, Part, same_origin_link};
use drift_core::{CancellationToken, Error, Result};
use drift_http::{HttpClient, filename};
use roxmltree::{Document, Node, ParsingOptions};
use std::{
    num::NonZeroU16,
    path::{Path, PathBuf},
};
use url::Url;

const DASH: &str = "urn:mpeg:dash:schema:mpd:2011";
const MAX_SEGMENTS: usize = 10_000;

pub fn is_manifest(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.path().to_ascii_lowercase().ends_with(".mpd")
}

pub fn checkpointed_bytes(stage: &Path) -> u64 {
    ["dash", "dash-audio"]
        .iter()
        .map(|kind| segments::checkpointed_bytes(stage, kind).unwrap_or_default())
        .fold(0, u64::saturating_add)
}

pub async fn download(
    client: &HttpClient,
    url: &Url,
    stage: &Path,
    stop: &CancellationToken,
    video_height: Option<NonZeroU16>,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    let (base, text) = segments::fetch_manifest(client, url.clone(), stop).await?;
    let Presentation {
        primary,
        audio,
        duration,
    } = parse(&base, &text, video_height)?;
    let original_name = filename(url, None);
    let stem = original_name
        .rsplit_once('.')
        .map_or(original_name.as_str(), |(name, _)| name);
    let name = format!("{stem}.{}", if primary.audio_only { "m4a" } else { "mp4" });
    let output = Manifest {
        kind: "dash",
        url: &base,
        text: &text,
    }
    .save(
        client,
        stage,
        stop,
        &name,
        primary.parts,
        (
            |name: &str, total, bytes| {
                report(name, if audio.is_some() { None } else { total }, bytes)
            },
            &advance,
        ),
    )
    .await?;
    if let Some(audio) = audio {
        let offset = output.metadata()?.len();
        let audio = Manifest {
            kind: "dash-audio",
            url: &base,
            text: &text,
        }
        .save(
            client,
            stage,
            stop,
            &name,
            audio.parts,
            (
                |name: &str, total: Option<u64>, bytes| {
                    report(
                        name,
                        total.and_then(|n| n.checked_add(offset)),
                        bytes.saturating_add(offset),
                    )
                },
                &advance,
            ),
        )
        .await?;
        let merged = crate::mux((&output, "mov"), (&audio, "mov"), stage, stop, duration).await?;
        let bytes = merged.metadata()?.len();
        report(&name, Some(bytes), bytes);
        return Ok(merged);
    }
    Ok(output)
}

struct Track {
    parts: Vec<Part>,
    audio_only: bool,
}

struct Presentation {
    primary: Track,
    audio: Option<Track>,
    duration: Option<f64>,
}

fn is(node: Node<'_, '_>, tag: &str) -> bool {
    node.has_tag_name((DASH, tag))
}

fn invalid() -> Error {
    Error::Message("The DASH manifest is invalid or uses unsupported segment addressing.".into())
}

fn parse(base: &Url, xml: &str, preferred: Option<NonZeroU16>) -> Result<Presentation> {
    let options = ParsingOptions {
        nodes_limit: 65_536,
        ..ParsingOptions::default()
    };
    let document = Document::parse_with_options(xml, options).map_err(|_| invalid())?;
    let root = document.root_element();
    if !is(root, "MPD") {
        return Err(invalid());
    }
    if root.descendants().any(|node| {
        is(node, "ContentProtection") || node.attributes().any(|attr| attr.name() == "default_KID")
    }) {
        return Err(Error::Message(
            "This DASH stream uses unsupported content protection.".into(),
        ));
    }
    if root.attribute("type").unwrap_or("static") != "static" {
        return Err(Error::Message("Open a completed DASH presentation.".into()));
    }
    let mut periods = root.children().filter(|node| is(*node, "Period"));
    let period = periods.next().ok_or_else(invalid)?;
    if periods.next().is_some() {
        return Err(Error::Message(
            "This DASH presentation spans multiple periods.".into(),
        ));
    }
    let duration = period
        .attribute("duration")
        .or_else(|| root.attribute("mediaPresentationDuration"))
        .and_then(|value| value.parse::<jiff::SignedDuration>().ok())
        .map(|duration| duration.as_secs_f64());

    let mut video = None;
    let mut audio = None;
    for set in period.children().filter(|node| is(*node, "AdaptationSet")) {
        for rep in set.children().filter(|node| is(*node, "Representation")) {
            let mime = rep
                .attribute("mimeType")
                .or_else(|| set.attribute("mimeType"));
            let (slot, preference) = match mime {
                Some("video/mp4") => (&mut video, preferred),
                Some("audio/mp4") => (&mut audio, None),
                _ => continue,
            };
            let rate = rep
                .attribute("bandwidth")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or_default();
            let height = rep
                .attribute("height")
                .or_else(|| set.attribute("height"))
                .and_then(|value| value.parse::<u16>().ok())
                .filter(|height| *height > 0);
            let rank = crate::quality_rank(height, rate, preference);
            if slot.is_none_or(|(best, _)| rank > best) {
                *slot = Some((rank, rep));
            }
        }
    }
    let audio = audio.map(|(_, rep)| rep);
    let rep = video.map(|(_, rep)| rep).or(audio).ok_or_else(|| {
        Error::Message("This DASH manifest has no supported MP4 representation.".into())
    })?;
    let primary = track(base, rep, duration, video.is_none())?;
    let codecs = rep
        .attribute("codecs")
        .or_else(|| rep.parent_element().and_then(|set| set.attribute("codecs")))
        .unwrap_or_default();
    let includes_audio = codecs.split(',').map(str::trim).any(|codec| {
        matches!(
            codec.split('.').next(),
            Some("mp4a" | "ac-3" | "ec-3" | "ac-4" | "opus" | "Opus" | "fLaC" | "alac")
        )
    });
    let audio = if video.is_some() && !includes_audio {
        audio
            .map(|rep| track(base, rep, duration, true))
            .transpose()?
    } else {
        None
    };
    Ok(Presentation {
        primary,
        audio,
        duration,
    })
}

fn track(
    manifest: &Url,
    rep: Node<'_, '_>,
    seconds: Option<f64>,
    audio_only: bool,
) -> Result<Track> {
    let ancestry: Vec<_> = rep.ancestors().filter(|node| node.is_element()).collect();
    let mut base = manifest.clone();
    for node in ancestry.iter().rev() {
        if let Some(value) = node
            .children()
            .find(|child| is(*child, "BaseURL"))
            .and_then(|child| child.text())
        {
            base = same_origin_link(&base, value.trim())?;
        }
    }
    let descriptors: Vec<_> = ancestry
        .iter()
        .flat_map(|node| {
            node.children().filter(|child| {
                is(*child, "SegmentTemplate")
                    || is(*child, "SegmentList")
                    || is(*child, "SegmentBase")
            })
        })
        .collect();
    let parts = match descriptors.first().map(|node| node.tag_name().name()) {
        Some("SegmentTemplate") => {
            let templates = descriptors
                .into_iter()
                .take_while(|node| is(*node, "SegmentTemplate"))
                .collect();
            template_parts(&base, rep, templates, seconds)?
        }
        Some("SegmentList") => {
            let lists: Vec<_> = descriptors
                .into_iter()
                .take_while(|node| is(*node, "SegmentList"))
                .collect();
            list_parts(&base, &lists)?
        }
        // SegmentBase indexes the same MP4 file. A full GET preserves the index
        // and all referenced data without relying on the index to select ranges.
        Some("SegmentBase") | None if base != *manifest && !base.path().ends_with('/') => {
            vec![part(&base, "", None)?]
        }
        _ => return Err(invalid()),
    };
    Ok(Track { parts, audio_only })
}

fn child<'a, 'input>(nodes: &[Node<'a, 'input>], name: &str) -> Option<Node<'a, 'input>> {
    nodes
        .iter()
        .find_map(|node| node.children().find(|child| is(*child, name)))
}

fn list_parts(base: &Url, lists: &[Node<'_, '_>]) -> Result<Vec<Part>> {
    let init = child(lists, "Initialization").ok_or_else(invalid)?;
    let mut parts = vec![part(
        base,
        init.attribute("sourceURL").unwrap_or_default(),
        init.attribute("range"),
    )?];
    let list = lists
        .iter()
        .find(|node| node.children().any(|item| is(item, "SegmentURL")))
        .ok_or_else(invalid)?;
    for segment in list.children().filter(|node| is(*node, "SegmentURL")) {
        if parts.len() > MAX_SEGMENTS {
            return Err(invalid());
        }
        parts.push(part(
            base,
            segment.attribute("media").unwrap_or_default(),
            segment.attribute("mediaRange"),
        )?);
    }
    Ok(parts)
}

fn part(base: &Url, path: &str, range: Option<&str>) -> Result<Part> {
    let url = same_origin_link(base, path)?;
    if url.as_str().len() > 8192 {
        return Err(invalid());
    }
    let range = range
        .map(|range| {
            let (start, end) = range.split_once('-').ok_or(Error::RangeMismatch)?;
            let start = start.parse::<u64>().map_err(|_| Error::RangeMismatch)?;
            let end = end.parse::<u64>().map_err(|_| Error::RangeMismatch)?;
            if start > end || end == u64::MAX {
                return Err(Error::RangeMismatch);
            }
            Ok((start, end))
        })
        .transpose()?;
    Ok(Part {
        url,
        range,
        encryption: None,
    })
}

fn template_parts(
    base: &Url,
    rep: Node<'_, '_>,
    templates: Vec<Node<'_, '_>>,
    seconds: Option<f64>,
) -> Result<Vec<Part>> {
    let attr = |key| templates.iter().find_map(|node| node.attribute(key));
    let number =
        |key, default| attr(key).map_or(Ok(default), |v| v.parse::<u64>().map_err(|_| invalid()));
    let timescale = number("timescale", 1)?;
    if timescale == 0 {
        return Err(invalid());
    }
    let offset = number("presentationTimeOffset", 0)?;
    let start = number("startNumber", 1)?;
    let end = seconds
        .map(|seconds| seconds * timescale as f64)
        .filter(|ticks| *ticks > 0.0 && *ticks < u64::MAX as f64)
        .and_then(|ticks| offset.checked_add(ticks.ceil() as u64));
    let id = rep.attribute("id").unwrap_or_default();
    let bandwidth = rep.attribute("bandwidth").unwrap_or_default();
    let init = attr("initialization").ok_or_else(invalid)?;
    let media = attr("media").ok_or_else(invalid)?;
    let mut parts = vec![part(
        base,
        &substitute(init, id, bandwidth, start, offset)?,
        None,
    )?];
    let times = if let Some(timeline) = child(&templates, "SegmentTimeline") {
        timeline_times(timeline, end)?
    } else {
        let length = number("duration", 0)?;
        let duration = end
            .and_then(|end| end.checked_sub(offset))
            .ok_or_else(invalid)?;
        if length == 0 || duration.div_ceil(length) > MAX_SEGMENTS as u64 {
            return Err(invalid());
        }
        (0..duration.div_ceil(length))
            .map(|n| {
                n.checked_mul(length)
                    .and_then(|delta| offset.checked_add(delta))
                    .ok_or_else(invalid)
            })
            .collect::<Result<Vec<_>>>()?
    };
    for (index, time) in times.into_iter().enumerate() {
        let number = start.checked_add(index as u64).ok_or_else(invalid)?;
        parts.push(part(
            base,
            &substitute(media, id, bandwidth, number, time)?,
            None,
        )?);
    }
    Ok(parts)
}

fn timeline_times(timeline: Node<'_, '_>, end: Option<u64>) -> Result<Vec<u64>> {
    let mut groups = timeline.children().filter(|node| is(*node, "S")).peekable();
    let mut times = Vec::new();
    let mut time = 0_u64;
    while let Some(group) = groups.next() {
        if let Some(explicit) = group.attribute("t") {
            time = explicit.parse().map_err(|_| invalid())?;
        }
        let length = group
            .attribute("d")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|length| *length > 0)
            .ok_or_else(invalid)?;
        let repeat = group
            .attribute("r")
            .unwrap_or("0")
            .parse::<i64>()
            .map_err(|_| invalid())?;
        let count = match repeat {
            0.. => repeat as u64 + 1,
            -1 => {
                let limit = match groups.peek() {
                    Some(next) => next.attribute("t").and_then(|t| t.parse::<u64>().ok()),
                    None => end,
                };
                limit
                    .and_then(|limit| limit.checked_sub(time))
                    .filter(|span| *span > 0)
                    .ok_or_else(invalid)?
                    .div_ceil(length)
            }
            _ => return Err(invalid()),
        };
        if count > (MAX_SEGMENTS - times.len()) as u64 {
            return Err(invalid());
        }
        for _ in 0..count {
            times.push(time);
            time = time.checked_add(length).ok_or_else(invalid)?;
        }
    }
    if times.is_empty() {
        return Err(invalid());
    }
    Ok(times)
}

fn substitute(template: &str, id: &str, bandwidth: &str, number: u64, time: u64) -> Result<String> {
    if template.len() > 8192 {
        return Err(invalid());
    }
    let mut result = String::new();
    let mut remaining = template;
    while let Some((prefix, tail)) = remaining.split_once('$') {
        result.push_str(prefix);
        let (variable, next) = tail.split_once('$').ok_or_else(invalid)?;
        remaining = next;
        match variable {
            "" => result.push('$'),
            "RepresentationID" if !id.is_empty() => result.push_str(id),
            _ => {
                let (name, format) = variable.split_once('%').unwrap_or((variable, ""));
                let value = match name {
                    "Number" => number,
                    "Time" => time,
                    "Bandwidth" => bandwidth.parse().map_err(|_| invalid())?,
                    _ => return Err(invalid()),
                };
                let width = if format.is_empty() {
                    0
                } else {
                    format
                        .strip_prefix('0')
                        .and_then(|value| value.strip_suffix('d'))
                        .and_then(|width| width.parse::<usize>().ok())
                        .filter(|width| (1..=16).contains(width))
                        .ok_or_else(invalid)?
                };
                result.push_str(&format!("{value:0width$}"));
            }
        }
        if result.len() > 8192 {
            return Err(invalid());
        }
    }
    result.push_str(remaining);
    Ok(result)
}
