//! Remote images, fetched only when the person allows it.
//!
//! The request says as little as possible: no cookies, no referrer, a
//! generic user agent, and only images, up to a size.

use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bigger images are refused.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

/// Pictures that would take more than this many pixels once drawn are
/// refused too: a few kilobytes of PNG can declare 20,000 × 20,000, which
/// is gigabytes in memory. 32 million is a large photo.
pub const MAX_PIXELS: u64 = 32_000_000;

/// What decoding a picture from outside may take: its sides and memory,
/// so a small file that declares a huge picture is refused before it is
/// drawn.
pub fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(MAX_PIXELS * 4 + 16 * 1024 * 1024);
    limits
}

/// A picture from outside decoded within [`limits`] and [`MAX_PIXELS`].
pub fn decode(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits());
    if !fits(bytes) {
        return None;
    }
    reader.decode().ok()
}

/// Whether a picture's declared size fits [`MAX_PIXELS`]. Only its header
/// is read. One whose size can't be read passes: nothing can draw it.
pub fn fits(bytes: &[u8]) -> bool {
    let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
    else {
        return true;
    };
    match reader.into_dimensions() {
        Ok((w, h)) => u64::from(w) * u64::from(h) <= MAX_PIXELS,
        Err(_) => true,
    }
}

/// How an SVG from outside is read: it draws only what it carries. Files
/// on the device and addresses it names are never opened, and a relative
/// name has no folder to start from.
pub(crate) fn svg_options() -> resvg::usvg::Options<'static> {
    resvg::usvg::Options {
        resources_dir: None,
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("not an http(s) address")]
    BadAddress,
    #[error("not an image the app can show: {0}")]
    NotAnImage(String),
    #[error("image larger than {MAX_BYTES} bytes or {MAX_PIXELS} pixels")]
    TooLarge,
    #[error("{0}")]
    Fetch(#[from] crate::safe_http::FetchError),
}

impl From<reqwest::Error> for ImageError {
    fn from(e: reqwest::Error) -> Self {
        ImageError::Fetch(e.into())
    }
}

/// All the remote images of one message together: past this, the rest
/// stay placeholders.
pub const MAX_TOTAL_BYTES: usize = 48 * 1024 * 1024;

/// Redirects an image may go through.
const MAX_REDIRECTS: usize = 5;

/// What the images of one message may still download, shared by its
/// fetches ([`fetch_within`]).
#[derive(Debug)]
pub struct Budget(std::sync::atomic::AtomicUsize);

impl Budget {
    pub fn new(bytes: usize) -> Budget {
        Budget(std::sync::atomic::AtomicUsize::new(bytes))
    }

    /// The bytes still left.
    pub fn remaining(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Takes `n` bytes; false, taking nothing, when fewer are left.
    fn take(&self, n: usize) -> bool {
        use std::sync::atomic::Ordering;
        let mut left = self.0.load(Ordering::SeqCst);
        loop {
            let Some(rest) = left.checked_sub(n) else {
                return false;
            };
            match self
                .0
                .compare_exchange_weak(left, rest, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
    }
}

/// How long a message's [`Budget`] lasts once it is first asked for: the
/// images of a message opened again later may come in again.
const BUDGET_LIFETIME: Duration = Duration::from_secs(10 * 60);

/// Messages whose budgets are kept at once; the oldest goes first.
const BUDGETS_KEPT: usize = 256;

/// The [`Budget`] of each message whose images are being fetched, so the
/// reading view, its original and every image in them draw from one
/// [`MAX_TOTAL_BYTES`], however many requests they take.
#[derive(Debug, Default)]
pub struct Budgets(std::sync::Mutex<std::collections::VecDeque<(String, Instant, Arc<Budget>)>>);

impl Budgets {
    pub const fn new() -> Budgets {
        Budgets(std::sync::Mutex::new(std::collections::VecDeque::new()))
    }

    /// The budget of the message `key` (any string naming it alone).
    pub fn of(&self, key: &str) -> Arc<Budget> {
        self.of_at(key, Instant::now())
    }

    fn of_at(&self, key: &str, now: Instant) -> Arc<Budget> {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.retain(|(_, since, _)| now.saturating_duration_since(*since) < BUDGET_LIFETIME);
        if let Some(at) = kept.iter().position(|(k, _, _)| k == key) {
            // Kept from being dropped first, its lifetime unchanged.
            if let Some(entry) = kept.remove(at) {
                let budget = entry.2.clone();
                kept.push_back(entry);
                return budget;
            }
        }
        let budget = Arc::new(Budget::new(MAX_TOTAL_BYTES));
        kept.push_back((key.to_owned(), now, budget.clone()));
        while kept.len() > BUDGETS_KEPT {
            kept.pop_front();
        }
        budget
    }
}

/// Kinds the app can draw (SVG can't be, and can carry scripts).
fn drawable(content_type: &str) -> bool {
    let t = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    [
        "image/png",
        "image/jpeg",
        "image/jpg",
        "image/gif",
        "image/webp",
        "image/bmp",
    ]
    .contains(&t.as_str())
}

/// The client images are fetched with: http or https (never https
/// redirected to http), public hosts only, a few redirects.
pub(crate) fn client() -> Result<crate::safe_http::SafeClient, ImageError> {
    Ok(crate::safe_http::SafeClient::new(
        RULES,
        Some("Mozilla/5.0"),
    )?)
}

/// A remote image, through [`crate::safe_http`]: http or https (never
/// https redirected to http), public hosts only, a few redirects.
pub async fn fetch(url: &str) -> Result<Vec<u8>, ImageError> {
    fetch_within(url, &Budget::new(MAX_BYTES)).await
}

/// [`fetch`], with what it downloads taken from `budget` too, for the
/// images of one message together ([`MAX_TOTAL_BYTES`]).
pub async fn fetch_within(url: &str, budget: &Budget) -> Result<Vec<u8>, ImageError> {
    fetch_with(&client()?, url, MAX_BYTES, budget).await
}

const RULES: crate::safe_http::Rules = crate::safe_http::Rules {
    https_only: false,
    max_redirects: MAX_REDIRECTS,
    timeout: Duration::from_secs(15),
};

/// [`fetch`] with a client already made, refusing an image larger than
/// `max` bytes ([`MAX_BYTES`] at most) and drawing from `budget`.
pub(crate) async fn fetch_with(
    client: &crate::safe_http::SafeClient,
    url: &str,
    max: usize,
    budget: &Budget,
) -> Result<Vec<u8>, ImageError> {
    let parsed = reqwest::Url::parse(url).map_err(|_| ImageError::BadAddress)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ImageError::BadAddress);
    }
    let cap = max.min(MAX_BYTES);
    // A message whose images took all they may sends no more requests.
    if cap == 0 || budget.remaining() == 0 {
        return Err(ImageError::TooLarge);
    }
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static(
            "image/webp,image/png,image/jpeg,image/gif;q=0.9",
        ),
    );
    read(client.get(parsed, headers).await?, cap, budget).await
}

async fn read(
    response: reqwest::Response,
    max: usize,
    budget: &Budget,
) -> Result<Vec<u8>, ImageError> {
    let mut response = response.error_for_status()?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if !drawable(&content_type) {
        return Err(ImageError::NotAnImage(content_type));
    }
    if response
        .content_length()
        .is_some_and(|n| n > max as u64 || n > budget.remaining() as u64)
    {
        return Err(ImageError::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > max || !budget.take(chunk.len()) {
            return Err(ImageError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    if !fits(&bytes) {
        return Err(ImageError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A PNG that says it is `w` × `h`, with no pixels in it: enough for
    /// its size to be read, nothing to draw.
    pub(crate) fn png_header(w: u32, h: u32) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut c = 0xFFFF_FFFFu32;
            for &b in bytes {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = b"IHDR".to_vec();
        chunk.extend(w.to_be_bytes());
        chunk.extend(h.to_be_bytes());
        chunk.extend([8, 6, 0, 0, 0]);
        out.extend(13u32.to_be_bytes());
        out.extend(&chunk);
        out.extend(crc(&chunk).to_be_bytes());
        // An empty IDAT: the reader stops there, its size known.
        for name in [&b"IDAT"[..], &b"IEND"[..]] {
            out.extend(0u32.to_be_bytes());
            out.extend(name);
            out.extend(crc(name).to_be_bytes());
        }
        out
    }

    #[test]
    fn pictures_that_declare_too_many_pixels_do_not_fit() {
        assert!(!fits(&png_header(20_000, 20_000)));
        assert!(fits(&png_header(4_000, 3_000)));
        assert!(fits(b"not a picture"));
        assert!(decode(&png_header(20_000, 20_000)).is_none());
    }

    #[test]
    fn an_svg_never_opens_a_file_it_names() {
        use resvg::usvg::{Node, Tree};
        let path = std::env::temp_dir().join(format!("piuma-svg-{}.png", std::process::id()));
        image::RgbImage::new(4, 4).save(&path).unwrap();
        let images = |href: &str, options: &resvg::usvg::Options| {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><image width="9" height="9" href="{href}"/></svg>"#
            );
            let tree = Tree::from_str(&svg, options).unwrap();
            fn count(nodes: &[Node]) -> usize {
                nodes
                    .iter()
                    .map(|n| match n {
                        Node::Image(_) => 1,
                        Node::Group(g) => count(g.children()),
                        _ => 0,
                    })
                    .sum()
            }
            count(tree.root().children())
        };
        let file = path.to_string_lossy();
        // The library's own way opens it; ours never does.
        assert_eq!(images(&file, &Default::default()), 1);
        assert_eq!(images(&file, &svg_options()), 0);
        assert_eq!(images("https://x.example/a.png", &svg_options()), 0);
        // What the picture carries is still drawn.
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&path).unwrap());
        let carried = format!("data:image/png;base64,{data}");
        assert_eq!(images(&carried, &svg_options()), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn only_drawable_kinds() {
        assert!(drawable("image/png"));
        assert!(drawable("Image/JPEG; charset=binary"));
        assert!(!drawable("image/svg+xml"));
        assert!(!drawable("text/html"));
        assert!(!drawable(""));
    }

    #[test]
    fn a_budget_runs_out() {
        let budget = Budget::new(10);
        assert!(budget.take(6));
        assert!(!budget.take(6));
        assert!(budget.take(4));
        assert!(!budget.take(1));
    }

    #[test]
    fn a_message_keeps_its_budget_for_a_while() {
        let budgets = Budgets::new();
        let now = Instant::now();
        let one = budgets.of_at("a", now);
        assert!(one.take(MAX_TOTAL_BYTES));
        assert!(!budgets.of_at("a", now + Duration::from_secs(60)).take(1));
        assert!(budgets.of_at("b", now).take(1));
        // Later, the message's images may come in again.
        assert!(budgets.of_at("a", now + BUDGET_LIFETIME).take(1));
        // Only so many messages are kept.
        for i in 0..BUDGETS_KEPT * 2 {
            budgets.of_at(&i.to_string(), now + BUDGET_LIFETIME);
        }
        assert_eq!(budgets.0.lock().unwrap().len(), BUDGETS_KEPT);
    }

    #[test]
    fn a_message_asked_for_again_is_kept_longer() {
        let budgets = Budgets::new();
        let now = Instant::now();
        let first = budgets.of_at("first", now);
        for i in 1..BUDGETS_KEPT {
            budgets.of_at(&i.to_string(), now);
        }
        // Asked for again, it is no longer the oldest kept...
        assert!(Arc::ptr_eq(&first, &budgets.of_at("first", now)));
        budgets.of_at("one more", now);
        assert!(Arc::ptr_eq(&first, &budgets.of_at("first", now)));
        // ...but it still lasts from when it was first asked for.
        assert!(!Arc::ptr_eq(
            &first,
            &budgets.of_at("first", now + BUDGET_LIFETIME)
        ));
    }

    /// A server answering every request with `answer`, and how many
    /// requests it was sent.
    async fn serve(answer: Vec<u8>) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(&answer).await;
                let _ = socket.shutdown().await;
            }
        });
        (port, asked)
    }

    #[tokio::test]
    async fn a_spent_budget_sends_no_request() {
        let (port, asked) = serve(png_answer(&png_header(10, 10))).await;
        let client = crate::safe_http::tests::test_client(RULES, &[]);
        let url = format!("http://127.0.0.1:{port}/a.png");
        assert!(matches!(
            fetch_with(&client, &url, MAX_BYTES, &Budget::new(0)).await,
            Err(ImageError::TooLarge)
        ));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_answer_longer_than_the_budget_is_not_read() {
        let picture = png_header(10, 10);
        let (port, asked) = serve(png_answer(&picture)).await;
        let client = crate::safe_http::tests::test_client(RULES, &[]);
        let url = format!("http://127.0.0.1:{port}/a.png");
        let budget = Budget::new(picture.len() - 1);
        assert!(matches!(
            fetch_with(&client, &url, MAX_BYTES, &budget).await,
            Err(ImageError::TooLarge)
        ));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Refused from its length alone: nothing taken from the budget.
        assert_eq!(budget.remaining(), picture.len() - 1);
    }

    fn png_answer(body: &[u8]) -> Vec<u8> {
        let mut answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        answer.extend_from_slice(body);
        answer
    }

    #[tokio::test]
    async fn the_images_of_a_message_share_their_budget() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let picture = png_header(10, 10);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let answer = png_answer(&picture);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(&answer).await;
                let _ = socket.shutdown().await;
            }
        });
        let client = crate::safe_http::tests::test_client(RULES, &[]);
        let url = format!("http://127.0.0.1:{port}/a.png");
        // Room for two of them, not three.
        let budget = Budget::new(picture.len() * 2 + picture.len() / 2);
        assert_eq!(
            fetch_with(&client, &url, MAX_BYTES, &budget).await.unwrap(),
            picture
        );
        assert_eq!(
            fetch_with(&client, &url, MAX_BYTES, &budget).await.unwrap(),
            picture
        );
        assert!(matches!(
            fetch_with(&client, &url, MAX_BYTES, &budget).await,
            Err(ImageError::TooLarge)
        ));
        // Another message has its own.
        let other = Budget::new(MAX_TOTAL_BYTES);
        assert!(fetch_with(&client, &url, MAX_BYTES, &other).await.is_ok());
    }

    #[tokio::test]
    async fn local_addresses_are_refused() {
        for url in [
            "http://127.0.0.1/a.png",
            "http://192.168.1.1/a.png",
            "http://[fd00::1]/a.png",
            "http://169.254.169.254/a.png",
        ] {
            let got = fetch(url).await;
            assert!(
                matches!(
                    got,
                    Err(ImageError::Fetch(crate::safe_http::FetchError::Refused(_)))
                ),
                "{url}: {got:?}"
            );
        }
    }

    #[tokio::test]
    async fn refuses_other_schemes() {
        assert!(matches!(
            fetch("file:///etc/passwd").await,
            Err(ImageError::BadAddress)
        ));
        assert!(matches!(
            fetch("nonsense").await,
            Err(ImageError::BadAddress)
        ));
    }
}
