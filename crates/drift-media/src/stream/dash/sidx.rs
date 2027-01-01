//! Static, single-level ISO BMFF segment indexes. Only resolve after selection,
//! so a quality preview never initiates a request for a media file.
use super::*;

pub(in crate::stream) const MAX_INDEX: usize = 1024 * 1024;

pub(super) fn configure(
    url: &Url,
    base: &Url,
    parents: &[Node<'_, '_>],
    track: &mut Track,
) -> Result<()> {
    let bases = || parents.iter().filter_map(|&p| child(p, "SegmentBase"));
    if base == url || bases().any(|b| child(b, "RepresentationIndex").is_some()) {
        return Err(invalid());
    }
    let Some(range) = bases().find_map(|b| b.attribute("indexRange")) else {
        // No index means a self-contained resource. Don't discard a separate init.
        if bases().any(|b| child(b, "Initialization").is_some()) {
            return Err(invalid());
        }
        track.parts.push(Part::new(url, base.as_str())?);
        return Ok(());
    };
    let (start, end) = byte_range(range)?;
    if end - start >= MAX_INDEX as u64 || end == u64::MAX {
        return Err(invalid());
    }
    let mut index = Part::new(url, base.as_str())?;
    index.range = Some((start, end));
    let init = if let Some(node) = bases().find_map(|b| child(b, "Initialization")) {
        listed(base, node, true)?
    } else {
        let mut part = Part::new(url, base.as_str())?;
        part.initialization = true;
        part.range = Some((0, start.checked_sub(1).ok_or_else(invalid)?));
        part
    };
    if (init.url == index.url && init.range.is_none_or(|(_, last)| last >= start))
        || init.range.is_some_and(|(a, b)| b - a >= PART as u64)
    {
        return Err(invalid());
    }
    track.parts.push(init);
    track.index = Some(index);
    Ok(())
}

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (bytes, rest) = data.split_first_chunk().ok_or_else(invalid)?;
    *data = rest;
    Ok(*bytes)
}

pub(in crate::stream) fn fragments(
    index: Part,
    mut data: &[u8],
) -> Result<impl ExactSizeIterator<Item = Part> + use<>> {
    let (_, last) = index.range.ok_or_else(invalid)?;
    let length = data.len() as u64;
    let size = u32::from_be_bytes(take(&mut data)?);
    if &take::<4>(&mut data)? != b"sidx" {
        return Err(invalid());
    }
    let declared = if size == 1 {
        u64::from_be_bytes(take(&mut data)?)
    } else {
        u64::from(size)
    };
    if declared != length || length > MAX_INDEX as u64 {
        return Err(invalid());
    }
    let version_flags = take::<4>(&mut data)?;
    let _id = take::<4>(&mut data)?;
    let scale = u32::from_be_bytes(take(&mut data)?);
    let offset = match version_flags {
        [0, 0, 0, 0] => {
            let _earliest = take::<4>(&mut data)?;
            u64::from(u32::from_be_bytes(take(&mut data)?))
        }
        [1, 0, 0, 0] => {
            let _earliest = take::<8>(&mut data)?;
            u64::from_be_bytes(take(&mut data)?)
        }
        _ => return Err(invalid()),
    };
    let reserved = take::<2>(&mut data)?;
    let count = usize::from(u16::from_be_bytes(take(&mut data)?));
    if scale == 0 || reserved != [0, 0] || count == 0 || data.len() != count * 12 {
        return Err(invalid());
    }

    // Validate every reference up front. Keep only offsets in memory until
    // each request, so a large reference count cannot multiply a long URL.
    let mut start = last
        .checked_add(1)
        .and_then(|n| n.checked_add(offset))
        .ok_or_else(invalid)?;
    let mut ranges = Vec::with_capacity(count);
    for _ in 0..count {
        let size = u32::from_be_bytes(take(&mut data)?);
        let duration = u32::from_be_bytes(take(&mut data)?);
        let _sap = take::<4>(&mut data)?;
        if size & (1 << 31) != 0 || size == 0 || size as usize > PART || duration == 0 {
            return Err(invalid());
        }
        let next = start.checked_add(u64::from(size)).ok_or_else(invalid)?;
        ranges.push((start, next - 1));
        start = next;
    }
    Ok(ranges.into_iter().map(move |range| Part {
        url: index.url.clone(),
        range: Some(range),
        timing: None,
        initialization: false,
        duration: 0.,
        discontinuity: 0,
        map: None,
        encryption: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Part {
        let url = Url::parse("https://example.test/media.mp4").unwrap();
        let mut index = Part::new(&url, "").unwrap();
        index.range = Some((44, 99));
        index
    }

    fn example(wide: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        let words: &[u32] = if wide {
            &[1, 0x73696478, 0, 72, 1 << 24, 1, 90000, 0, 0, 1, 10, 2]
        } else {
            &[56, 0x73696478, 0, 1, 90000, 0, 10, 2]
        };
        for n in words.iter().chain(&[100, 1000, 0, 200, 1000, 0]) {
            bytes.extend(n.to_be_bytes());
        }
        bytes
    }

    #[test]
    fn versions_and_nonzero_offsets() {
        for wide in [false, true] {
            let mut part = index();
            let mut start = 110;
            if wide {
                part.range = Some((28, 99));
                start += 1 << 32;
            }
            let parts = fragments(part, &example(wide))
                .unwrap()
                .map(|p| p.range.unwrap())
                .collect::<Vec<_>>();
            assert_eq!(parts, [(start, start + 99), (start + 100, start + 299)]);
        }
    }

    #[test]
    fn truncated_nested_or_overflowing_boxes_are_refused() {
        let original = example(false);
        for end in 0..original.len() {
            let mut truncated = original[..end].to_vec();
            if end >= 4 {
                truncated[..4].copy_from_slice(&(end as u32).to_be_bytes());
            }
            assert!(fragments(index(), &truncated).is_err());
        }
        for (word, value) in [
            (0, 55u32),
            (1, 0),
            (2, 1),
            (2, 2 << 24),
            (4, 0),
            (7, 0),
            (7, 3),
            (8, 0),
            (8, (PART + 1) as u32),
            (9, 0),
            (11, 0x80000001),
        ] {
            let mut bytes = original.clone();
            bytes[word * 4..word * 4 + 4].copy_from_slice(&value.to_be_bytes());
            assert!(fragments(index(), &bytes).is_err());
        }
        for last in [u64::MAX, u64::MAX - 5, u64::MAX - 205] {
            let mut part = index();
            part.range = Some((last - 55, last));
            assert!(fragments(part, &original).is_err());
        }
    }

    #[test]
    fn inherited_init_must_not_overlap_index() {
        let url = Url::parse("https://example.test/file.mpd").unwrap();
        let manifest = r#"<MPD><Period><AdaptationSet contentType="audio">
            <SegmentBase><Initialization range="0-43"/></SegmentBase>
            <Representation><BaseURL>media.mp4</BaseURL><SegmentBase indexRange="44-99"/></Representation>
            </AdaptationSet></Period></MPD>"#;
        let selected = tracks(&url, manifest.as_bytes(), None).unwrap();
        assert_eq!(selected[0].index.as_ref().unwrap().range, Some((44, 99)));
        assert_eq!(selected[0].parts[0].range, Some((0, 43)));
        assert!(
            tracks(
                &url,
                manifest.replace("44-99", "44-1048619").as_bytes(),
                None
            )
            .is_ok()
        );
        for bad in ["0-0", "43-99", "45-44", "44-1048620", "+44-99", "44-"] {
            assert!(tracks(&url, manifest.replace("44-99", bad).as_bytes(), None).is_err());
        }
    }
}
