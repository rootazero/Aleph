//! Read-only element selection on an explicitly frozen managed preview.

use aleph_cdp::methods::page::{self, ScreenshotFormat, VisualViewport};
use aleph_cdp::SessionId;
use aleph_protocol::browser_live::{
    CaptureElementRequest, CaptureElementResult, CaptureScreenshot, CssRect, ViewportCssPx,
    MAX_CAPTURE_IMAGE_BASE64,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::LiveProfileOwner;
use crate::browser::error::BrowserError;

const MAX_FRAME_BYTES: usize = 320 * 1024;
const QUALITY: u8 = 74;

// This runs in a named isolated world. Page scripts cannot replace the DOM
// methods or reset the mutation counter used to validate the frozen frame.
const SETUP: &str = r#"(() => {
  if (globalThis.alephSelection) return;
  let revision = 0;
  const observer = new MutationObserver(() => revision++);
  observer.observe(document, {subtree:true, childList:true, attributes:true, characterData:true});
  for (const source of [window, window.visualViewport]) {
    source?.addEventListener('resize', () => revision++);
    source?.addEventListener('scroll', () => revision++);
  }
  globalThis.alephSelection = {
    revision() { if (observer.takeRecords().length) revision++; return revision; },
    viewport() {
      const v = visualViewport;
      return v && {
        innerWidth, innerHeight,
        visual: { pageX: v.pageLeft, pageY: v.pageTop, clientWidth: v.width, clientHeight: v.height, scale: v.scale },
      };
    },
    hit(x, y) {
      const viewport = visualViewport;
      if (!viewport) return null;
      const node = document.elementFromPoint(x + viewport.offsetLeft, y + viewport.offsetTop);
      if (!node || ['iframe', 'frame', 'embed', 'object'].includes(node.localName)) return null;
      const rect = node.getBoundingClientRect();
      const left = Math.max(0, rect.left - viewport.offsetLeft);
      const top = Math.max(0, rect.top - viewport.offsetTop);
      const right = Math.min(viewport.width, rect.right - viewport.offsetLeft);
      const bottom = Math.min(viewport.height, rect.bottom - viewport.offsetTop);
      if (left > x || top > y || right <= x || bottom <= y) return null;
      const parts = [];
      let el = node;
      for (; el && parts.length < 24; el = el.parentElement) {
        const tag = CSS.escape(el.localName);
        let position = 1;
        let scanned = 0;
        for (let sibling = el.previousElementSibling; sibling; sibling = sibling.previousElementSibling) {
          if (++scanned > 4096) return null;
          if (sibling.localName === el.localName) position++;
        }
        parts.unshift(`${tag}:nth-of-type(${position})`);
      }
      if (el) return null;
      return { locator: ':root' + parts.slice(1).map(part => ' > ' + part).join(''), bounds: { x: left, y: top, width: right-left, height: bottom-top } };
    }
  };
})()"#;

pub(crate) struct FrozenFrame {
    pub(crate) jpeg: Vec<u8>,
    pub(crate) viewport: ViewportCssPx,
    geometry: ViewportGeometry,
    screenshot_hash: [u8; 32],
    context: u64,
    revision: u64,
    page_url: String,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ViewportGeometry {
    inner_width: u32,
    inner_height: u32,
    visual: VisualViewport,
}

#[derive(Deserialize, PartialEq)]
struct Hit {
    locator: String,
    bounds: CssRect,
}

fn stale() -> BrowserError {
    BrowserError::ActionFailed("selection changed; load a fresh preview and select again".into())
}

impl LiveProfileOwner {
    pub(crate) async fn freeze_selection(
        &self,
        target: &str,
        epoch: u64,
    ) -> Result<FrozenFrame, BrowserError> {
        let _mutation = self.mutations.lock().await;
        let session = self.selection_session(target, epoch).await?;
        let tree = page::get_frame_tree(&self.conn, Some(&session))
            .await
            .map_err(|_| stale())?;
        let root = tree.frame;
        let mut url = url::Url::parse(&root.url).map_err(|_| stale())?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(stale());
        }
        url.set_query(None);
        url.set_fragment(None);
        if url.as_str().len() > 2048 {
            return Err(stale());
        }
        let world = self
            .conn
            .call(
                Some(&session),
                "Page.createIsolatedWorld",
                json!({
                    "frameId": root.id, "worldName": "aleph-design-selection",
                }),
            )
            .await
            .map_err(|_| stale())?;
        let context = world["executionContextId"].as_u64().ok_or_else(stale)?;
        self.selection_eval(&session, context, SETUP).await?;
        let revision = self.selection_revision(&session, context).await?;
        let (geometry, raw_jpeg) = self.selection_pixels(&session, context).await?;
        if self.selection_revision(&session, context).await? != revision
            || self.document_epoch(target) != epoch
        {
            return Err(stale());
        }
        let screenshot_hash = Sha256::digest(&raw_jpeg).into();
        let jpeg = visible_jpeg(raw_jpeg, &geometry).ok_or_else(stale)?;
        let viewport = ViewportCssPx {
            width: geometry.visual.client_width.floor() as u32,
            height: geometry.visual.client_height.floor() as u32,
        };
        Ok(FrozenFrame {
            jpeg,
            viewport,
            geometry,
            screenshot_hash,
            context,
            revision,
            page_url: url.into(),
        })
    }

    pub(crate) async fn capture_selection(
        &self,
        target: &str,
        epoch: u64,
        frame: &FrozenFrame,
        point: &CaptureElementRequest,
    ) -> Result<CaptureElementResult, BrowserError> {
        let _mutation = self.mutations.lock().await;
        let session = self.selection_session(target, epoch).await?;
        if self.selection_revision(&session, frame.context).await? != frame.revision {
            return Err(stale());
        }
        let hit = format!("globalThis.alephSelection.hit({}, {})", point.x, point.y);
        let before: Hit =
            serde_json::from_value(self.selection_eval(&session, frame.context, &hit).await?)
                .map_err(|_| stale())?;
        let (geometry, jpeg) = self.selection_pixels(&session, frame.context).await?;
        let after: Hit =
            serde_json::from_value(self.selection_eval(&session, frame.context, &hit).await?)
                .map_err(|_| stale())?;
        let screenshot_hash: [u8; 32] = Sha256::digest(&jpeg).into();
        if geometry != frame.geometry
            || screenshot_hash != frame.screenshot_hash
            || before != after
            || before.locator.len() > 768
            || self.selection_revision(&session, frame.context).await? != frame.revision
            || self.document_epoch(target) != epoch
        {
            return Err(stale());
        }
        let screenshot = crop(frame, &before.bounds).unwrap_or(CaptureScreenshot::Unavailable);
        Ok(CaptureElementResult {
            locator: before.locator,
            bounds: before.bounds,
            page_url: frame.page_url.clone(),
            screenshot,
        })
    }

    async fn selection_session(&self, target: &str, epoch: u64) -> Result<SessionId, BrowserError> {
        if !self.route_available(target) || self.document_epoch(target) != epoch {
            return Err(stale());
        }
        self.resolve_session(target).await
    }

    async fn selection_eval(
        &self,
        session: &SessionId,
        context: u64,
        expression: &str,
    ) -> Result<Value, BrowserError> {
        let mut reply = self
            .conn
            .call(
                Some(session),
                "Runtime.evaluate",
                json!({
                    "expression": expression, "contextId": context, "returnByValue": true,
                }),
            )
            .await
            .map_err(|_| stale())?;
        if reply.get("exceptionDetails").is_some() {
            return Err(stale());
        }
        Ok(reply["result"]["value"].take())
    }

    async fn selection_revision(
        &self,
        session: &SessionId,
        context: u64,
    ) -> Result<u64, BrowserError> {
        self.selection_eval(session, context, "globalThis.alephSelection.revision()")
            .await?
            .as_u64()
            .ok_or_else(stale)
    }

    async fn selection_viewport(
        &self,
        session: &SessionId,
        context: u64,
    ) -> Result<ViewportGeometry, BrowserError> {
        let geometry: ViewportGeometry = serde_json::from_value(
            self.selection_eval(session, context, "globalThis.alephSelection.viewport()")
                .await?,
        )
        .map_err(|_| stale())?;
        let visual = geometry.visual;
        if !(1..=8192).contains(&geometry.inner_width)
            || !(1..=8192).contains(&geometry.inner_height)
            || !(1.0..=8192.0).contains(&visual.client_width)
            || !(1.0..=8192.0).contains(&visual.client_height)
            || !visual.scale.is_finite()
            || visual.scale <= 0.0
        {
            return Err(stale());
        }
        Ok(geometry)
    }

    async fn selection_pixels(
        &self,
        session: &SessionId,
        context: u64,
    ) -> Result<(ViewportGeometry, Vec<u8>), BrowserError> {
        let geometry = self.selection_viewport(session, context).await?;
        // A CDP screenshot clip changes the page scale in Chromium. Capture
        // the rendered viewport and trim the scrollbars from that raster.
        let jpeg = page::capture_screenshot(
            &self.conn,
            Some(session),
            ScreenshotFormat::Jpeg { quality: QUALITY },
            false,
        )
        .await
        .map_err(|_| stale())?;
        if jpeg.is_empty()
            || jpeg.len() > MAX_FRAME_BYTES
            || self.selection_viewport(session, context).await? != geometry
        {
            return Err(stale());
        }
        Ok((geometry, jpeg))
    }
}

fn decode_jpeg(jpeg: &[u8]) -> Option<image::DynamicImage> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(jpeg), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

fn encode_jpeg(image: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, QUALITY)
        .encode_image(image)
        .ok()?;
    Some(jpeg)
}

fn visible_jpeg(jpeg: Vec<u8>, geometry: &ViewportGeometry) -> Option<Vec<u8>> {
    let image = decode_jpeg(&jpeg)?;
    let visual = geometry.visual;
    let width = (f64::from(image.width()) * visual.client_width * visual.scale
        / f64::from(geometry.inner_width))
    .round() as u32;
    let height = (f64::from(image.height()) * visual.client_height * visual.scale
        / f64::from(geometry.inner_height))
    .round() as u32;
    if width == 0 || height == 0 || width > image.width() || height > image.height() {
        return None;
    }
    if (width, height) == (image.width(), image.height()) {
        return Some(jpeg);
    }
    let trimmed = encode_jpeg(&image.crop_imm(0, 0, width, height))?;
    (trimmed.len() <= MAX_FRAME_BYTES).then_some(trimmed)
}

fn crop(frame: &FrozenFrame, bounds: &CssRect) -> Option<CaptureScreenshot> {
    let image = decode_jpeg(&frame.jpeg)?;
    let scale_x = f64::from(image.width()) / frame.geometry.visual.client_width;
    let scale_y = f64::from(image.height()) / frame.geometry.visual.client_height;
    let x = (bounds.x * scale_x).floor() as u32;
    let y = (bounds.y * scale_y).floor() as u32;
    let right = (((bounds.x + bounds.width) * scale_x).ceil() as u32).min(image.width());
    let bottom = (((bounds.y + bounds.height) * scale_y).ceil() as u32).min(image.height());
    let width = right.checked_sub(x)?;
    let height = bottom.checked_sub(y)?;
    if width == 0 || height == 0 {
        return None;
    }
    let jpeg = encode_jpeg(&image.crop_imm(x, y, width, height))?;
    if jpeg.len().div_ceil(3) * 4 > MAX_CAPTURE_IMAGE_BASE64 {
        return None;
    }
    Some(CaptureScreenshot::Image {
        jpeg_base64: STANDARD.encode(jpeg),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::engine::{Engine, EngineHandle, TabEntry};
    use aleph_cdp::{CdpConnection, ConnectOptions};
    use aleph_protocol::browser_live::ViewerFrameRef;
    use base64::Engine as _;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    #[ignore = "requires an isolated Chromium and the local Design selection fixture"]
    async fn chromium_selection_crops_the_painted_element_and_refuses_a_changed_page() {
        let ws = std::env::var("ALEPH_DESIGN_TEST_CDP").expect("isolated Chromium websocket");
        let url = std::env::var("ALEPH_DESIGN_TEST_URL").expect("local fixture URL");
        let conn = CdpConnection::connect(
            &ws,
            ConnectOptions {
                command_timeout: Duration::from_secs(5),
            },
        )
        .await
        .unwrap();
        let target = aleph_cdp::methods::target::create_target(&conn, &url)
            .await
            .unwrap();
        let reply = conn
            .call(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target.as_str(), "flatten": true }),
            )
            .await
            .unwrap();
        let session = SessionId(reply["sessionId"].as_str().unwrap().to_owned());
        let handle = Arc::new(EngineHandle::for_test(Engine::Chromium, "p", conn));
        handle
            .tabs
            .lock()
            .await
            .entries
            .insert(target.0.clone(), TabEntry::new(session.clone()));
        let owner = handle.live_owner();
        let mut ready = false;
        for _ in 0..50 {
            let reply = owner.conn.call(Some(&session), "Runtime.evaluate", json!({
                "expression": "document.readyState === 'complete' && !!document.querySelector('#pick')", "returnByValue": true,
            })).await.unwrap();
            if reply["result"]["value"] == true {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(ready, "selection fixture loaded");
        let epoch = owner.document_epoch(target.as_str());
        let start = std::time::Instant::now();
        let frozen = owner
            .freeze_selection(target.as_str(), epoch)
            .await
            .unwrap();
        let request = CaptureElementRequest {
            resource_id: "fixture".into(),
            frame: ViewerFrameRef {
                connection_epoch: 1,
                stream_epoch: 1,
                seq: 1,
            },
            x: 90.0,
            y: 90.0,
        };
        let capture = owner
            .capture_selection(target.as_str(), epoch, &frozen, &request)
            .await
            .unwrap();
        assert!(capture.locator.ends_with("button:nth-of-type(1)"));
        assert!(!capture.page_url.contains('?'));
        assert_eq!(
            capture.bounds,
            CssRect {
                x: 64.0,
                y: 72.0,
                width: 160.0,
                height: 80.0
            }
        );
        let CaptureScreenshot::Image { jpeg_base64 } = capture.screenshot else {
            panic!("expected JPEG")
        };
        let bytes = STANDARD.decode(jpeg_base64).unwrap();
        let crop = image::load_from_memory(&bytes).unwrap().into_rgb8();
        assert_eq!(crop.dimensions(), (160, 80));
        let [red, green, blue] = crop.get_pixel(25, 20).0;
        assert!(red > 180 && green < 80 && blue < 90);
        eprintln!(
            "Chromium freeze and pick: {:?}, viewport {}x{}, JPEG {} bytes",
            start.elapsed(),
            frozen.viewport.width,
            frozen.viewport.height,
            bytes.len()
        );
        owner
            .conn
            .call(
                Some(&session),
                "Runtime.evaluate",
                json!({
                    "expression": "document.querySelector('#pick').style.left = '90px'",
                }),
            )
            .await
            .unwrap();
        assert!(owner
            .capture_selection(target.as_str(), epoch, &frozen, &request)
            .await
            .is_err());
        let refreshed = owner
            .freeze_selection(target.as_str(), epoch)
            .await
            .unwrap();
        let moved = owner
            .capture_selection(target.as_str(), epoch, &refreshed, &request)
            .await
            .unwrap();
        assert_eq!(moved.bounds.x, 90.0);

        owner.conn.call(Some(&session), "Runtime.evaluate", json!({
            "expression": "new Promise(resolve => { scrollTo(0, 40); requestAnimationFrame(() => resolve(scrollY)); })",
            "awaitPromise": true, "returnByValue": true,
        })).await.unwrap();
        assert!(owner
            .capture_selection(target.as_str(), epoch, &refreshed, &request)
            .await
            .is_err());
        let scrolled_frame = owner
            .freeze_selection(target.as_str(), epoch)
            .await
            .unwrap();
        let scrolled = owner
            .capture_selection(target.as_str(), epoch, &scrolled_frame, &request)
            .await
            .unwrap();
        assert_eq!(scrolled.bounds.y, 32.0);

        owner
            .conn
            .call(
                Some(&session),
                "Emulation.setPageScaleFactor",
                json!({ "pageScaleFactor": 1.25 }),
            )
            .await
            .unwrap();
        let zoomed = owner
            .freeze_selection(target.as_str(), epoch)
            .await
            .unwrap();
        assert_ne!(zoomed.viewport.width, scrolled_frame.viewport.width);
        assert!(owner
            .capture_selection(target.as_str(), epoch, &scrolled_frame, &request)
            .await
            .is_err());
        owner
            .capture_selection(target.as_str(), epoch, &zoomed, &request)
            .await
            .unwrap();

        aleph_cdp::methods::page::navigate(&owner.conn, Some(&session), "about:blank")
            .await
            .unwrap();
        assert!(owner
            .capture_selection(target.as_str(), epoch, &zoomed, &request)
            .await
            .is_err());
    }
}
