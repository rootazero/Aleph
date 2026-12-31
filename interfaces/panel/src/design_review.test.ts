import { DesignReviewModel } from "aleph/panel";
import { expect, test } from "nsh/test";

test("design review loads retained sources through the native class", () => {
  const model = new DesignReviewModel();
  const key = { session_instance: "instance", review_id: "choices", revision: "9007199254740993" };
  const sources = ["9007199254740992", "9007199254740993"].map(revision => ({
    source: { canvas_id: "same", revision }, annotations: [], decision: null, interaction: null,
  }));
  const review = { review_id: key.review_id, revision: key.revision, sources, derived: null };
  let next = model.begin(key, { session_instance: key.session_instance, review });
  for (const { source } of sources) {
    expect(model.review()).toBeNull();
    const request = { ...key, source, chunk: 0 };
    expect(next).toEqual(request);
    // Standard Base64 of {"title":"demo","shapes":[],"decks":[],"timeline":null}.
    next = model.accept({ ...request, chunks: 1, data: ["eyJ0aXRsZSI6ImRlbW8iLCJzaGFwZXMiOltdLCJkZWNrcyI6W10sInRpbWVsaW5lIjpudWxsfQ=="] });
  }
  expect(next).toBe(true);
  expect(model.review()).toEqual(review);
  expect(model.preview(sources[1].source)).toEqual({ source: sources[1].source, title: "demo", shapes: [], decks: [], timeline: null });
  expect(model.visibleTargets(null, "", false)).toBeNull();
  model.dispose();
});
