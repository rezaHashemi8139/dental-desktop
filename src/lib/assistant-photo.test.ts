import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { fittedSize, photoData, sortFiles } from "./assistant-photo.ts";

describe("fittedSize", () => {
  test("the longest side becomes 1,600 px, and nothing is made larger (AC-45)", () => {
    assert.deepEqual(fittedSize(4000, 3000), { width: 1600, height: 1200 });
    assert.deepEqual(fittedSize(3000, 4000), { width: 1200, height: 1600 });
    assert.deepEqual(fittedSize(800, 600), { width: 800, height: 600 });
    assert.deepEqual(fittedSize(20000, 3), { width: 1600, height: 1 });
  });
});

describe("sortFiles", () => {
  const file = (name: string, type: string) => ({ name, type });
  const photo = file("a.jpg", "image/jpeg");
  const sound = file("b.MP3", "audio/mpeg");
  const both = { photos: true, audio: true };

  test("photos, one recording, and what is neither", () => {
    const other = file("scan.pdf", "application/pdf");
    assert.deepEqual(sortFiles([photo, sound, other, file("c.webp", "image/webp")], both), {
      photos: [photo, file("c.webp", "image/webp")],
      audio: sound,
      refused: other,
    });
  });

  test("other pictures and videos are refused", () => {
    for (const other of [file("a.svg", "image/svg+xml"), file("a.gif", "image/gif"), file("a.heic", ""), file("a.mp4", "video/mp4")]) {
      assert.equal(sortFiles([other], both).refused, other, other.name);
    }
  });

  test("what may not be sent now is refused", () => {
    assert.equal(sortFiles([photo], { photos: false, audio: true }).refused, photo);
    assert.equal(sortFiles([sound], { photos: true, audio: false }).refused, sound);
  });
});

test("Rust gets the bytes without the address in front", () => {
  assert.equal(photoData({ id: 1, url: "data:image/jpeg;base64,/9j/AA==" }), "/9j/AA==");
});
