//! Browser-session link paint history. The DOM and JS engine never receive it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex, atomic::Ordering};

use donnatella_css::Color;
use donnatella_dom::{Document, NodeId};
use donnatella_net::Url;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Partition {
    // Schemeful site and exact origin are distinct even for same-site ports
    // and subdomains. Only top-level documents are enrolled for now.
    site: (String, String),
    origin: (String, String, u16),
}

impl Partition {
    pub(crate) fn top_level(url: &str) -> Option<Self> {
        let url = http_url(Url::parse(url).ok()?)?;
        let host = url.host_str();
        let domain = donnatella_storage::registrable_site_host(host).unwrap_or(host);
        Some(Self {
            site: (url.scheme.clone(), domain.to_owned()),
            origin: (url.scheme.clone(), host.to_owned(), url.port_or_default()?),
        })
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Visit {
    partition: Partition,
    destination: String,
}

impl Visit {
    pub(crate) fn new(partition: Partition, destination: &str) -> Option<Self> {
        Some(Self { partition, destination: http_url(Url::parse(destination).ok()?)?.to_string() })
    }
}

fn http_url(mut url: Url) -> Option<Url> {
    let default_port = match url.scheme() { "http" => 80, "https" => 443, _ => return None };
    if url.host_str().is_empty() || !url.username.is_empty() || url.password.is_some() {
        return None;
    }
    if url.port == Some(default_port) {
        url.port = None;
    }
    Some(url)
}

#[derive(Default)]
struct History {
    partitions: HashMap<Partition, HashSet<String>>,
    oldest: VecDeque<Visit>,
}

impl History {
    fn record(&mut self, visit: Visit) {
        const SESSION_LIMIT: usize = 4096;
        let destinations = self.partitions.entry(visit.partition.clone()).or_default();
        if !destinations.insert(visit.destination.clone()) {
            return;
        }
        if self.oldest.len() == SESSION_LIMIT {
            let expired = self.oldest.pop_front().expect("history filled its session limit");
            if let Some(destinations) = self.partitions.get_mut(&expired.partition) {
                destinations.remove(&expired.destination);
                if destinations.is_empty() {
                    self.partitions.remove(&expired.partition);
                }
            }
        }
        self.oldest.push_back(visit);
    }

    fn destinations(&self, partition: &Partition) -> HashSet<String> {
        self.partitions.get(partition).cloned().unwrap_or_default()
    }
}

static HISTORY: LazyLock<Mutex<History>> = LazyLock::new(|| Mutex::new(History::default()));

pub(crate) fn is_private() -> bool {
    crate::PRIVATE_MODE.load(Ordering::Relaxed)
}

pub(crate) fn record(visit: Visit) {
    if !is_private() {
        HISTORY.lock().unwrap().record(visit);
    }
}

pub(crate) fn text_ink(
    doc: &Document, partition: &Partition, colors: HashMap<NodeId, (NodeId, Color)>,
) -> HashMap<NodeId, Color> {
    if is_private() {
        return HashMap::new();
    }
    let destinations = HISTORY.lock().unwrap().destinations(partition);
    matching_ink(doc, &destinations, colors)
}

fn matching_ink(
    doc: &Document, destinations: &HashSet<String>, colors: HashMap<NodeId, (NodeId, Color)>,
) -> HashMap<NodeId, Color> {
    let mut links = HashMap::new();
    colors.into_iter().filter_map(|(node, (link, ink))| {
        let visited = links.entry(link).or_insert_with(|| {
            doc.content_attribute(link, "href")
                .and_then(|href| crate::image_map::resolved_link_url(doc, href))
                .and_then(http_url)
                .is_some_and(|url| destinations.contains(&url.to_string()))
        });
        (*visited).then_some((node, ink))
    }).flat_map(|(element, ink)| {
        // Layout's ordinary text runs retain their DOM text node IDs.
        doc.children(element).iter().copied().filter(|&node| {
            matches!(doc.kind(node), donnatella_dom::NodeKind::Text { .. } | donnatella_dom::NodeKind::Cdata { .. })
        }).map(move |node| (node, ink))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visits_are_partitioned_by_schemeful_site_and_exact_source_origin() {
        let source = Partition::top_level("https://www.example.com/index").unwrap();
        let visit = Visit::new(source.clone(), "https://destination.test:443/page?one#two").unwrap();
        let mut history = History::default();
        history.record(visit);
        assert_eq!(history.destinations(&source), HashSet::from(["https://destination.test/page?one#two".into()]));
        for unrelated in [
            "https://example.com/other", "https://www.example.com:444/", "http://www.example.com/",
            "https://other.test/", "https://destination.test/",
        ] {
            assert!(history.destinations(&Partition::top_level(unrelated).unwrap()).is_empty());
        }
        assert!(Partition::top_level("file:///tmp/example").is_none());
        assert!(Visit::new(source, "https://name:secret@destination.test/").is_none());
    }

    #[test]
    fn paint_resolves_links_from_current_document_base() {
        let mut doc = donnatella_html::parse(
            "<base href='https://links.example.test/other/'><a id=a href='page#part'>link</a>",
        );
        doc.url = Some("https://source.example.test/origin/index".into());
        let link = doc.get_element_by_id("a").unwrap();
        let colors = HashMap::from([(link, (link, Color::BLACK))]);
        let unvisited = HashSet::from(["https://source.example.test/origin/page#part".into()]);
        assert!(matching_ink(&doc, &unvisited, colors.clone()).is_empty());
        let visited = HashSet::from(["https://links.example.test/other/page#part".into()]);
        assert_eq!(matching_ink(&doc, &visited, colors), HashMap::from([(doc.children(link)[0], Color::BLACK)]));
    }
}
