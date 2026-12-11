use crate::{HttpClient, identity_encoding};
use drift_core::{CancellationToken, Error, Result, WebDavResource, validate_url};
use roxmltree::{Document, Node, ParsingOptions};
use std::{collections::HashSet, time::Duration};
use url::Url;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const DAV: &str = "DAV:";

pub fn list_blocking(
    address: &str,
    proxy: &drift_core::proxy::ProxySettings,
) -> Result<Vec<WebDavResource>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let client = HttpClient::new(Default::default(), proxy, None)?;
    runtime.block_on(list(&client, address, &CancellationToken::new()))
}

pub async fn list(
    client: &HttpClient,
    address: &str,
    stop: &CancellationToken,
) -> Result<Vec<WebDavResource>> {
    tokio::time::timeout(
        Duration::from_secs(20),
        list_collection(client, validate_url(address)?, stop),
    )
    .await
    .map_err(|_| Error::Transient("The WebDAV directory request timed out.".into()))?
}

async fn list_collection(
    client: &HttpClient,
    url: Url,
    stop: &CancellationToken,
) -> Result<Vec<WebDavResource>> {
    let (url, mut response) = client.propfind(url, stop).await?;
    if response.status().as_u16() != 207 || !identity_encoding(response.headers()) {
        return Err(Error::Message(format!(
            "The WebDAV server returned HTTP {} instead of a directory listing.",
            response.status().as_u16()
        )));
    }
    let mut xml = Vec::new();
    while let Some(chunk) = response.chunk(stop).await? {
        if xml.len() + chunk.len() > MAX_BYTES {
            return Err(Error::Message(
                "The WebDAV directory response exceeds 2 MiB.".into(),
            ));
        }
        xml.extend_from_slice(&chunk);
    }
    parse(
        &url,
        std::str::from_utf8(&xml).map_err(|_| invalid_response())?,
    )
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|child| child.has_tag_name((DAV, name)))
}

fn parse(url: &Url, xml: &str) -> Result<Vec<WebDavResource>> {
    let options = ParsingOptions {
        nodes_limit: 65_536,
        ..ParsingOptions::default()
    };
    let document = Document::parse_with_options(xml, options).map_err(|_| invalid_response())?;
    let root = document.root_element();
    if !root.has_tag_name((DAV, "multistatus")) {
        return Err(invalid_response());
    }
    let mut base = url.clone();
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    let mut resources = Vec::new();
    let mut seen = HashSet::new();
    for member in root
        .children()
        .filter(|node| node.has_tag_name((DAV, "response")))
    {
        let Some(address) = child(member, "href").and_then(|node| node.text()) else {
            continue;
        };
        let Some(mut resolved) = base
            .join(address.trim())
            .ok()
            .and_then(|url| validate_url(url.as_str()).ok())
        else {
            continue;
        };
        if resolved.origin() != base.origin() {
            continue;
        }
        let Some(relative) = resolved.path().strip_prefix(base.path()) else {
            continue;
        };
        let relative = relative.trim_end_matches('/');
        if relative.is_empty() || relative.contains('/') {
            continue;
        }
        let mut size = None;
        let mut resource_type = None;
        for properties in member
            .children()
            .filter(|node| node.has_tag_name((DAV, "propstat")))
        {
            let ok = child(properties, "status")
                .and_then(|node| node.text())
                .and_then(|status| status.split_whitespace().nth(1))
                .and_then(|status| status.parse::<u16>().ok())
                .is_some_and(|status| (200..300).contains(&status));
            if !ok {
                continue;
            }
            let Some(properties) = child(properties, "prop") else {
                continue;
            };
            if let Some(element) = child(properties, "resourcetype") {
                resource_type = Some(child(element, "collection").is_some());
            }
            if let Some(length) = child(properties, "getcontentlength").and_then(|node| node.text())
            {
                size = length.trim().parse().ok();
            }
        }
        let Some(collection) = resource_type else {
            continue;
        };
        let name = drift_core::safe_name(
            &percent_encoding::percent_decode_str(relative).decode_utf8_lossy(),
        );
        resolved.set_fragment(None);
        let url = resolved.to_string();
        if seen.insert(url.clone()) {
            resources.push(WebDavResource {
                url,
                name,
                collection,
                size: (!collection).then_some(size).flatten(),
            });
        }
    }
    resources.sort_by_cached_key(|entry| (!entry.collection, entry.name.to_lowercase()));
    Ok(resources)
}

fn invalid_response() -> Error {
    Error::Message("The WebDAV server returned an invalid directory response.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn webdav_requests_one_level_and_returns_accessible_children() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/collection/", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            let mut headers = String::new();
            loop {
                let start = headers.len();
                assert_ne!(stream.read_line(&mut headers).unwrap(), 0);
                if &headers[start..] == "\r\n" {
                    break;
                }
            }
            assert!(headers.starts_with("PROPFIND /collection/ HTTP/1.1\r\n"));
            let headers = headers.to_ascii_lowercase();
            assert!(headers.contains("depth: 1\r\n"));
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let mut request_body = vec![0; content_length];
            stream.read_exact(&mut request_body).unwrap();
            assert!(
                String::from_utf8(request_body)
                    .unwrap()
                    .contains("<resourcetype/>")
            );
            let xml = "<d:multistatus xmlns:d=\"DAV:\">\
                <d:response><d:href>/collection/folder/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>\
                <d:response><d:href>/collection/report%20copy.txt</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>24</d:getcontentlength></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>\
                <d:response><d:href>/collection/restricted</d:href><d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 403 Forbidden</d:status></d:propstat></d:response>\
                <d:response><d:href>https://example.test/collection/elsewhere</d:href><d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>\
                </d:multistatus>";
            write!(
                stream.get_mut(),
                "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}",
                xml.len()
            )
            .unwrap();
        });

        let resources = list_blocking(&address, &drift_core::proxy::ProxySettings::Direct).unwrap();
        assert_eq!(resources.len(), 2);
        assert_eq!(resources[0].name, "folder");
        assert!(resources[0].collection);
        assert_eq!(resources[1].name, "report copy.txt");
        assert_eq!(resources[1].size, Some(24));
        assert!(resources[1].url.ends_with("/report%20copy.txt"));
        server.join().unwrap();
    }
}
