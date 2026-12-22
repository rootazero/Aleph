export function designSelectionFixture() {
  const tuple = { connection_epoch: 4, stream_epoch: 8, seq: 12 };
  const header = new TextEncoder().encode(JSON.stringify({
    version: 1, resource_id: "prototype", ...tuple, captured_at_ms: 7,
    viewport_css_px: { width: 320, height: 240 }, content_type: "image/jpeg",
    binding: { principal: { identity_type: "user", user_id: "fixture" },
      task: { session_key: "s-1", run_id: "r-1" },
      target: { profile: "managed", browser_session_id: "browser", target_id: "tab" } },
  }));
  // A minimal payload is enough for the headless layout and the native frame codec.
  const jpeg = new Uint8Array([0xff, 0xd8, 0xff, 0xd9]);
  const frame = new Uint8Array(8 + header.length + jpeg.length);
  const sizes = new DataView(frame.buffer);
  sizes.setUint32(0, header.length);
  sizes.setUint32(4, jpeg.length);
  frame.set(header, 8);
  frame.set(jpeg, 8 + header.length);
  const encoded = btoa(String.fromCharCode(...frame));
  const screenshot = btoa(String.fromCharCode(...jpeg));
  const capture = {
    locator: ":root > body > button", page_url: "https://prototype.test/",
    bounds: { x: 10, y: 20, width: 100, height: 40 },
    screenshot: { status: "image", jpeg_base64: screenshot },
  };
  return { tuple, encoded, screenshot, capture };
}
