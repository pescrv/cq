import test from "node:test";
import assert from "node:assert/strict";
import { aprsComment, describePayload, tidyError } from "../src/lib/describe.ts";

test("decoder payloads read as one line, not JSON", () => {
  assert.equal(describePayload("vor", { bearing_deg: 136.7, station_id: null }), "137°");
  assert.equal(describePayload("vor", { bearing_deg: 359.8, station_id: "MAD" }), "MAD · 0°");
  assert.equal(
    describePayload("dmr", { color_code: 1, data_type: "voice_lc_header", link_control: { flco: 0, dst_id: 91, src_id: 2132603 } }),
    "2132603 → TG 91 · CC1 · voice header",
  );
  assert.equal(describePayload("lora", { sf: 7, payload_ascii: "hi", crc_valid: false }), "hi · SF7 · CRC error");
  assert.equal(describePayload("pocsag", { address: 42, text: "PAGE" }), "42 · PAGE");
  assert.equal(describePayload("acars", { reg: "EC-MYB", flight: "EC-MYB", label: "H1", text: "POS" }), "EC-MYB · H1 · POS");
  assert.equal(describePayload("ft8", { message: "CQ EA4URE IN80", audio_hz: 1500.2 }), "CQ EA4URE IN80 · 1500 Hz");
});

test("an unknown payload is left to the server's text", () => {
  assert.equal(describePayload("aprs", { info: "x" }), null);
  assert.equal(describePayload("ft8", {}), null);
  assert.equal(describePayload("vor", null), null);
});

test("an APRS position is left to the map", () => {
  assert.equal(aprsComment("!4025.00N/00342.00W>090/045 Mobile"), "090/045 Mobile");
  assert.equal(aprsComment("@270900z4041.00N/00338.00W_180/005 WX"), "180/005 WX");
  assert.equal(aprsComment("=4018.10N/00331.40W["), "");
  assert.equal(aprsComment(">status text"), ">status text");
});

test("nested server errors are shortened", () => {
  assert.equal(
    tidyError("failed to open source: device unavailable: failed to connect rtl_tcp://h:1: device unavailable: failed to connect to rtl_tcp at h:1: Connection refused (os error 111)"),
    "Radio unreachable: h:1: Connection refused",
  );
  assert.equal(tidyError("APRS stopped: source error: end of IQ stream"), "APRS stopped: end of IQ stream");
});
