import { host } from "nsh";
import "../../App";

// The headless app owns its File prototype in a separate engine from the test.
const read = File.prototype.arrayBuffer;
File.prototype.arrayBuffer = async function () {
  await host.call("aleph.rpc", { method: "test.readAttachment" });
  return read.call(this);
};
