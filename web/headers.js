// A service worker that adds two headers to every file of this folder.
//
// QEMU has several threads, which share memory. Browsers allow that only on pages with these
// headers, and GitHub Pages cannot send any.

addEventListener("install", () => skipWaiting());
addEventListener("activate", (event) => event.waitUntil(clients.claim()));

addEventListener("fetch", (event) => {
  const { request } = event;
  if (new URL(request.url).origin !== location.origin) return;
  event.respondWith(
    fetch(request).then((answer) => {
      const headers = new Headers(answer.headers);
      headers.set("Cross-Origin-Opener-Policy", "same-origin");
      headers.set("Cross-Origin-Embedder-Policy", "require-corp");
      const { status, statusText } = answer;
      return new Response(answer.body, { status, statusText, headers });
    }),
  );
});
