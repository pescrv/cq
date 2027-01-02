import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { engineError, isDesktop, rtlTcpUri } from "../src/lib/desktop.ts";

describe("desktop app", () => {
  it("builds an rtl_tcp URI from a typed address", () => {
    assert.equal(rtlTcpUri(" 192.168.1.10 "), "rtl_tcp://192.168.1.10:1234");
    assert.equal(rtlTcpUri("pi.local:2000"), "rtl_tcp://pi.local:2000");
    assert.equal(rtlTcpUri("rtl_tcp://[::1]:1234"), "rtl_tcp://[::1]:1234");
    for (const bad of ["", "host:0", "host:99999", "a b", "http://host"]) assert.equal(rtlTcpUri(bad), null);
  });

  it("is off in a browser, and reads the host's errors", () => {
    assert.equal(isDesktop(), false);
    assert.deepEqual(engineError({ noDevice: true, message: "none" }), { noDevice: true, message: "none" });
    assert.deepEqual(engineError("boom"), { noDevice: false, message: "boom" });
  });
});
