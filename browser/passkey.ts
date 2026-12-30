// Passkeys and security keys: a passkey signing in on its own from the sign-in
// page, a key answering a sign-in's second step, and adding one on Account.
//
// The server writes WebAuthn's options with their binary fields as base64url
// (koan_auth::webauthn) and reads the answers back the same way. That is done
// here by hand: what a password manager's extension answers with has the
// fields, and not always the methods that would write them out.
//
// Listeners sit on the document, so a form patched in later works too.
//
// It also sends a code's form (`data-once`) once: a code is spent by the first
// of two clicks, and the second would be answered that the sign-in is over.

const decode = (text: string) =>
  Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));

const encode = (buffer: ArrayBuffer) =>
  btoa(String.fromCharCode(...new Uint8Array(buffer)))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");

/** `request_options` and `passkey_options`, as the server writes them. */
interface Request {
  rpId: string;
  challenge: string;
  timeout: number;
  allowCredentials: Descriptor[];
  userVerification: UserVerificationRequirement;
}

/** `creation_options`. */
interface Creation {
  rp: { id: string; name: string };
  user: { id: string; name: string; displayName: string };
  challenge: string;
  pubKeyCredParams: PublicKeyCredentialParameters[];
  timeout: number;
  excludeCredentials: Descriptor[];
  authenticatorSelection: AuthenticatorSelectionCriteria;
  attestation: AttestationConveyancePreference;
}

interface Descriptor {
  type: "public-key";
  id: string;
}

const keys = (list: Descriptor[]) => list.map(({ type, id }) => ({ type, id: decode(id) }));

/** Something to say in the page's words, by their key. */
class Failure extends Error {}

/** The page's words for what went wrong. */
function words(e: unknown) {
  const name = e instanceof DOMException ? e.name : "";
  const key =
    typeof PublicKeyCredential === "undefined"
      ? "unsupported"
      : name === "NotAllowedError"
        ? "cancelled"
        : name === "InvalidStateError"
          ? "registered"
          : "failed";
  const said = document.querySelector<HTMLTemplateElement>("#passkey-words")?.content;
  return said?.querySelector(`[data-k="${key}"]`)?.textContent ?? key;
}

function say(form: HTMLFormElement, text: string) {
  const out = form.querySelector<HTMLElement>("[data-passkey-error]");
  if (!out) return;
  out.textContent = text;
  out.hidden = !text;
}

function field(form: HTMLFormElement, name: string) {
  const input = form.elements.namedItem(name);
  if (!(input instanceof HTMLInputElement)) throw new Failure(`the form has no ${name}`);
  return input;
}

const FORBIDDEN = "refused (403)";

/** A challenge, and the ticket that names it, from the address in `form`'s data. */
async function ask<T>(url: string | undefined, signal: AbortSignal | null = null) {
  if (!url) throw new Failure("the form names nowhere to ask");
  const answer = await fetch(url, { method: "POST", headers: { "x-dither": "1" }, signal });
  if (!answer.ok) throw new Failure(`refused (${answer.status})`);
  return (await answer.json()) as { ticket: string; options: T };
}

// What the page offers by itself as it loads, withdrawn when the button asks
// outright: a browser has one such request at a time.
const offer = new AbortController();
let offered: Promise<unknown> = Promise.resolve();

/** Withdraws it, and waits until it has gone. Not for long: an extension's stand-in may never say. */
function withdraw() {
  offer.abort();
  return Promise.race([offered, new Promise((done) => setTimeout(done, 300))]);
}

/**
 * Has a key sign the form's challenge, and sends it. The second step's form carries its challenge; the sign-in page's
 * asks for one. With a `signal` to withdraw it by, passkeys are offered among the username's suggestions rather than in
 * a prompt.
 */
async function signIn(form: HTMLFormElement, signal?: AbortSignal) {
  const given = form.dataset["options"];
  const { ticket, options }: { ticket?: string; options: Request } = given
    ? { options: JSON.parse(given) }
    : await ask<Request>(form.dataset["challenge"], signal);
  const request: CredentialRequestOptions = {
    publicKey: {
      ...options,
      challenge: decode(options.challenge),
      allowCredentials: keys(options.allowCredentials),
    },
  };
  if (signal) {
    request.mediation = "conditional";
    request.signal = signal;
  }
  const key = await navigator.credentials.get(request);
  if (!(key instanceof PublicKeyCredential)) throw new Failure("no key answered");
  const response = key.response as AuthenticatorAssertionResponse;
  if (ticket) field(form, "ticket").value = ticket;
  field(form, "assertion").value = JSON.stringify({
    id: encode(key.rawId),
    clientDataJson: encode(response.clientDataJSON),
    authenticatorData: encode(response.authenticatorData),
    signature: encode(response.signature),
    userHandle: response.userHandle ? encode(response.userHandle) : null,
  });
  form.submit();
}

/** Has the browser make a key, and sends it with the form it was named in, whose answer draws the section again. */
async function register(form: HTMLFormElement) {
  const asked = await ask<Creation>(form.dataset["begin"]).catch((e: unknown) => {
    // The password was typed too long ago, which the form's own answer says.
    if (e instanceof Failure && e.message === FORBIDDEN) return null;
    throw e;
  });
  if (!asked) return void form.dispatchEvent(new CustomEvent("dither-key"));
  const { ticket, options } = asked;
  const key = await navigator.credentials.create({
    publicKey: {
      ...options,
      challenge: decode(options.challenge),
      user: { ...options.user, id: decode(options.user.id) },
      excludeCredentials: keys(options.excludeCredentials),
    },
  });
  if (!(key instanceof PublicKeyCredential)) throw new Failure("no key answered");
  const response = key.response as AuthenticatorAttestationResponse;
  field(form, "ticket").value = ticket;
  field(form, "registration").value = JSON.stringify({
    clientDataJson: encode(response.clientDataJSON),
    attestationObject: encode(response.attestationObject),
  });
  form.dispatchEvent(new CustomEvent("dither-key"));
}

let sent = -Infinity;

document.addEventListener(
  "submit",
  (event) => {
    const form = event.target;
    if (!(form instanceof HTMLFormElement)) return;
    if ("once" in form.dataset) {
      // For a while and not for good: the request may be stopped, or fail.
      if (event.timeStamp - sent < 5000) event.preventDefault();
      else sent = event.timeStamp;
      return;
    }
    const registers = "passkeyRegister" in form.dataset;
    if (!registers && !("passkeySignIn" in form.dataset)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    const button = form.querySelector("button");
    if (button?.ariaDisabled === "true") return;
    if (button) button.ariaDisabled = "true";
    say(form, "");
    const free = () => {
      if (button) button.ariaDisabled = null;
    };
    // A sign-in that was sent leaves the page, so its button stays as it is.
    (registers ? register(form).then(free) : withdraw().then(() => signIn(form))).catch((e) => {
      say(form, words(e));
      free();
    });
  },
  true,
);

// On the sign-in page the browser's passkeys are offered as it loads, beside
// its passwords. Nobody asked for that, so a failure says nothing, and the
// button is there to ask outright.
const login = document.querySelector<HTMLFormElement>("form[data-passkey-sign-in][data-challenge]");
if (login && typeof PublicKeyCredential !== "undefined") {
  offered = Promise.resolve(PublicKeyCredential.isConditionalMediationAvailable?.())
    .then((can) => (can ? signIn(login, offer.signal) : undefined))
    .catch(() => {});
}

// A module, whose names are its own.
export {};
