import crypto from "node:crypto";

export function base64UrlEncode(input) {
  const buffer = Buffer.isBuffer(input) ? input : Buffer.from(input);
  return buffer
    .toString("base64")
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/g, "");
}

export function createPkcePair({ verifierBytes = 32 } = {}) {
  if (!Number.isInteger(verifierBytes) || verifierBytes < 32) {
    throw new Error("verifierBytes must be an integer >= 32");
  }

  const verifier = base64UrlEncode(crypto.randomBytes(verifierBytes));
  const challenge = base64UrlEncode(
    crypto.createHash("sha256").update(verifier).digest(),
  );

  return {
    code_verifier: verifier,
    code_challenge: challenge,
    code_challenge_method: "S256",
  };
}

function checkedUrl(value) {
  const url = new URL(value);
  const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  if (url.username || url.password || url.hash || url.search ||
      (url.protocol !== "https:" && !(loopback && url.protocol === "http:"))) {
    throw new Error("Expected an HTTPS endpoint or local development URL");
  }
  return url;
}

// The helper uses a pre-registered Keycloak client. Check its issuer and
// advertised endpoints before opening the browser or accepting a code.
export async function loadIssuer(issuer, fetchImpl = fetch) {
  const url = checkedUrl(issuer);
  url.pathname = url.pathname.replace(/\/$/, "") + "/.well-known/openid-configuration";
  const response = await fetchImpl(url, {
    headers: { accept: "application/json" }, redirect: "error", signal: AbortSignal.timeout(10000),
  });
  if (!response.ok) throw new Error("Keycloak discovery failed");
  const metadata = await response.json();
  if (metadata.issuer !== issuer ||
      metadata.authorization_endpoint !== buildAuthorizationEndpoint(issuer) ||
      metadata.token_endpoint !== buildTokenEndpoint(issuer) ||
      !metadata.code_challenge_methods_supported?.includes("S256")) {
    throw new Error("Keycloak issuer, endpoints or S256 metadata mismatch");
  }
  return { issuer, requireIssuer: metadata.authorization_response_iss_parameter_supported === true };
}

export function verifyIssuer(params, { issuer, requireIssuer }) {
  const values = params.getAll("iss");
  if (values.length === 0 && !requireIssuer) return;
  if (values.length !== 1 || values[0] !== issuer) {
    throw new Error("Invalid or missing authorization response issuer");
  }
}

export function buildAuthorizationEndpoint(issuerUrl) {
  const issuer = checkedUrl(issuerUrl);
  const pathname = issuer.pathname.replace(/\/$/, "");
  return new URL(
    `${pathname}/protocol/openid-connect/auth`,
    issuer.origin,
  ).href;
}

export function buildTokenEndpoint(issuerUrl) {
  const issuer = checkedUrl(issuerUrl);
  const pathname = issuer.pathname.replace(/\/$/, "");
  return new URL(
    `${pathname}/protocol/openid-connect/token`,
    issuer.origin,
  ).href;
}

export function buildPkceAuthorizationUrl({
  issuerUrl,
  clientId,
  redirectUri,
  scopes = ["openid"],
  resource,
  state,
  nonce,
  codeChallenge,
  codeChallengeMethod = "S256",
  prompt = "login",
}) {
  const { code_verifier, code_challenge, code_challenge_method } =
    codeChallenge ? {
      code_verifier: null,
      code_challenge: codeChallenge,
      code_challenge_method: codeChallengeMethod,
    } : createPkcePair();

  const url = new URL(buildAuthorizationEndpoint(issuerUrl));
  url.searchParams.set("response_type", "code");
  url.searchParams.set("client_id", clientId);
  url.searchParams.set("redirect_uri", redirectUri);
  url.searchParams.set("scope", Array.from(new Set(["openid", ...scopes])).join(" "));
  url.searchParams.set("code_challenge", code_challenge);
  url.searchParams.set("code_challenge_method", code_challenge_method);
  if (state) {
    url.searchParams.set("state", state);
  }
  if (nonce) {
    url.searchParams.set("nonce", nonce);
  }
  if (prompt) {
    url.searchParams.set("prompt", prompt);
  }
  if (code_challenge_method !== "S256") throw new Error("PKCE requires S256");
  url.searchParams.set("resource", checkedUrl(resource).href);

  return {
    authorization_url: url.href,
    code_verifier,
    code_challenge,
    code_challenge_method,
  };
}

export async function exchangeAuthorizationCode({
  issuerUrl,
  clientId,
  clientSecret,
  redirectUri,
  code,
  codeVerifier,
  resource,
}) {
  const tokenEndpoint = buildTokenEndpoint(issuerUrl);
  const body = new URLSearchParams({
    grant_type: "authorization_code",
    client_id: clientId,
    redirect_uri: redirectUri,
    code,
    code_verifier: codeVerifier,
    resource: checkedUrl(resource).href,
  });

  if (clientSecret) {
    body.set("client_secret", clientSecret);
  }

  const response = await fetch(tokenEndpoint, {
    method: "POST",
    redirect: "error",
    signal: AbortSignal.timeout(15000),
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body,
  });

  const text = await response.text();
  if (!response.ok) {
    throw new Error(
      "Token exchange failed, HTTP " + response.status,
    );
  }

  return JSON.parse(text);
}
