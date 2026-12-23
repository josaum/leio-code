import { listen } from "../server.js";
import { register } from "./catalog.mjs";
import { jobs } from "./jobs.mjs";

if (!process.send || process.env.LEIO_APPS_SDK_HOST !== "127.0.0.1" ||
    process.env.LEIO_APPS_SDK_PORT !== "0" || process.env.LEIO_APPS_SDK_AUTH_MODE !== "none") {
  throw new Error("Run the isolated loopback conformance command");
}
const server = listen({ register, extensions: [jobs] });
server.once("listening", () => process.send({ port: server.address().port }));
process.once("disconnect", () => process.exit(0));
