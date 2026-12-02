//! Model-facing messages shared by Canvas renderers.

pub const CANVAS_TOOL: &str = "canvas";
const ANNOTATION_GAP: f64 = 40.0;

/// Generate and place an image in an existing frame.
#[must_use]
pub fn generation_message(
    canvas_id: &str,
    frame_id: &str,
    prompt: &str,
    reference_count: usize,
) -> String {
    let refs_line = match reference_count {
        0 => String::new(),
        1 => "1 reference image is attached.\n".to_string(),
        n => format!("{n} reference images are attached.\n"),
    };
    let tool = CANVAS_TOOL;
    format!(
        "[canvas] Generate an image for frame {frame_id} on canvas {canvas_id}.\n\
         Prompt: {prompt}\n\
         {refs_line}\
         Steps: \
         1) call `{tool}` (action=\"get\", canvas_id=\"{canvas_id}\", detail=\"summary\") to read the frame. \
         2) generate the image with `image_generate`. \
         3) call `{tool}` (action=\"insert_image\", canvas_id=\"{canvas_id}\", frame_id=\"{frame_id}\", \
         location=<the generated image file path or data: URL>) — this places the image in the \
         frame's box and replaces the frame."
    )
}

/// Place an image regenerated from the two attached images beside the original.
#[must_use]
pub fn annotation_message(
    canvas_id: &str,
    image_id: &str,
    [x, y, w, h]: [f64; 4],
    annotated_asset_id: &str,
) -> String {
    let target_x = x + w + ANNOTATION_GAP;
    let tool = CANVAS_TOOL;
    format!(
        "[canvas] Regenerate the image {image_id} on canvas {canvas_id} following the user's \
         annotations.\n\
         Two images are attached: the original, then the original with the annotation marks drawn \
         on top (also stored as canvas asset {annotated_asset_id}). Produce a clean new image that \
         applies what the annotations ask for — the marks themselves must not appear in the \
         result.\n\
         Steps: \
         1) call `{tool}` (action=\"get\", canvas_id=\"{canvas_id}\", detail=\"summary\") if you need \
         more context. \
         2) generate the new image with `image_generate`, using the attachments as reference. \
         3) call `{tool}` (action=\"insert_image\", canvas_id=\"{canvas_id}\", x={target_x:.0}, \
         y={y:.0}, w={w:.0}, h={h:.0}, location=<the generated image>) to place it beside the \
         original."
    )
}
