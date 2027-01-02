//! Explicit hyperlink downloads and the user-selected save destination.

use donnatella_dom::{Document, NodeId};
use donnatella_net::{Client, FetchResponse, ReferrerPolicy, Url};
use gtk4::prelude::*;
use gtk4::{gio, glib};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Request {
    url: String,
    source: String,
    suggested_name: String,
    pub(crate) opaque_origin: bool,
    referrer_policy: ReferrerPolicy,
}

pub(crate) struct Ready {
    name: String,
    bytes: Vec<u8>,
}

impl Request {
    pub(crate) fn from_link(doc: &Document, node: NodeId, url: &str) -> Option<Self> {
        if !doc.is_html_element(node, "a") && !doc.is_html_element(node, "area") {
            return None;
        }
        let suggested_name = doc.content_attribute(node, "download")?.to_owned();
        doc.content_attribute(node, "href")?;
        let noreferrer = doc.content_attribute(node, "rel").is_some_and(|value| {
            value
                .split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case("noreferrer"))
        });
        let referrer_policy = if noreferrer {
            ReferrerPolicy::NoReferrer
        } else {
            ReferrerPolicy::from_attribute(
                doc.content_attribute(node, "referrerpolicy").unwrap_or(""),
            )
        };
        Some(Self {
            url: url.to_owned(),
            source: doc.url.clone().unwrap_or_else(|| "about:blank".to_owned()),
            suggested_name,
            opaque_origin: false,
            referrer_policy,
        })
    }

    pub(crate) fn fetch(self) -> Result<Ready, &'static str> {
        let url = Url::parse(&self.url).map_err(|_| "Invalid download URL")?;
        let source = Url::parse(&self.source).ok();
        let from_local_file = !self.opaque_origin
            && source
                .as_ref()
                .is_some_and(|source| source.scheme() == "file");
        let store = crate::store();
        let client = Client {
            policy: donnatella_net::ResourcePolicy::default().for_document(&self.source),
            transport_store: Some(store.clone()),
            cookies: Some(store),
            max_response_bytes: Some(64 * 1024 * 1024),
            referer: (!self.opaque_origin).then(|| self.source.clone()),
            referrer_policy: if self.opaque_origin {
                ReferrerPolicy::NoReferrer
            } else {
                self.referrer_policy
            },
            ..Default::default()
        };
        let response = match url.scheme() {
            "http" | "https" => donnatella_net::fetch_http_with(&client, &self.url),
            "data" => donnatella_net::fetch_with(&client, &self.url),
            "file" if from_local_file => donnatella_net::fetch_with(&client, &self.url),
            _ => return Err("Download URL blocked"),
        }
        .map_err(|error| match error {
            donnatella_net::Error::ResponseTooLarge => "Download exceeds the 64 MiB buffer limit",
            _ => "Download failed",
        })?;
        self.check_response(&url, source.as_ref(), from_local_file, response)
    }

    fn check_response(
        self,
        initial: &Url,
        source: Option<&Url>,
        from_local_file: bool,
        response: FetchResponse,
    ) -> Result<Ready, &'static str> {
        if !(200..300).contains(&response.status) || matches!(response.status, 204 | 205 | 206) {
            return Err("Download server returned no complete file");
        }
        let same_origin = match initial.scheme() {
            "data" => response.final_url.scheme() == "data",
            "file" => from_local_file && response.final_url.scheme() == "file",
            _ => {
                !self.opaque_origin
                    && !response.crossed_origin
                    && source.is_some_and(|source| {
                        source.same_http_origin(initial)
                            && source.same_http_origin(&response.final_url)
                    })
            }
        };
        let mut dispositions = response
            .headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("content-disposition"))
            .map(|(_, value)| value.as_str());
        let disposition = dispositions
            .next()
            .filter(|_| dispositions.next().is_none());
        let filename = crate::download_filename::select(
            disposition,
            Some(&self.suggested_name),
            same_origin,
            &response.final_url.to_string(),
        );
        if !same_origin && !filename.attachment {
            return Err("The download server did not offer an attachment");
        }
        Ok(Ready {
            name: filename.name,
            bytes: response.body,
        })
    }
}

/// The user's download directory (`XDG_DOWNLOAD_DIR` in `user-dirs.dirs`).
/// Where that is not set up, its usual name and then the home directory.
fn folder() -> Option<std::path::PathBuf> {
    let home = glib::home_dir();
    glib::user_special_dir(glib::UserDirectory::Downloads).into_iter()
        .chain([home.join("Downloads"), home])
        .find(|folder| folder.is_dir())
}

impl Ready {
    pub(crate) fn prompt(
        self,
        widget: &crate::WebView,
        callback: impl FnOnce(&'static str) + 'static,
    ) {
        let parent = widget
            .root()
            .and_then(|root| root.downcast::<gtk4::Window>().ok());
        let dialog = gtk4::FileDialog::builder()
            .title("Save Download")
            .initial_name(&self.name)
            .modal(true)
            .build();
        if let Some(folder) = folder() {
            dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        glib::MainContext::default().spawn_local(async move {
            let message = match dialog.save_future(parent.as_ref()).await {
                Ok(file) => {
                    if file
                        .replace_contents_future(
                            self.bytes,
                            None,
                            false,
                            gio::FileCreateFlags::REPLACE_DESTINATION,
                        )
                        .await
                        .is_ok()
                    {
                        "Download saved"
                    } else {
                        "Could not save the download"
                    }
                }
                Err(error)
                    if error.matches(gtk4::DialogError::Cancelled)
                        || error.matches(gtk4::DialogError::Dismissed) =>
                {
                    "Download canceled"
                }
                Err(_) => "Could not open the download dialog",
            };
            callback(message);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_origin_responses_require_an_unambiguous_attachment() {
        let source = Url::parse("https://example.test/page").unwrap();
        let initial = Url::parse("https://example.test/start").unwrap();
        let request = || Request {
            url: initial.to_string(),
            source: source.to_string(),
            suggested_name: "link.txt".into(),
            opaque_origin: false,
            referrer_policy: ReferrerPolicy::default(),
        };
        let response = |headers: &[&str], status| FetchResponse {
            final_url: initial.clone(),
            crossed_origin: true,
            status,
            reason: String::new(),
            version: "HTTP/1.1".into(),
            headers: headers
                .iter()
                .map(|value| ("content-disposition".into(), (*value).into()))
                .collect(),
            body: vec![0, 128, 255],
        };
        assert!(
            request()
                .check_response(&initial, Some(&source), false, response(&[], 200))
                .is_err()
        );
        assert!(
            request()
                .check_response(
                    &initial,
                    Some(&source),
                    false,
                    response(&["attachment", "inline"], 200)
                )
                .is_err()
        );
        assert!(
            request()
                .check_response(
                    &initial,
                    Some(&source),
                    false,
                    response(&["attachment"], 404)
                )
                .is_err()
        );
        let download = request()
            .check_response(
                &initial,
                Some(&source),
                false,
                response(&["attachment; filename=server.txt"], 200),
            )
            .unwrap();
        assert_eq!(download.name, "server.txt");
        assert_eq!(download.bytes, [0, 128, 255]);
    }
}
