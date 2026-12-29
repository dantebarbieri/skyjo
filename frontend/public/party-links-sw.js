// Imported by the generated service worker. Workers from before party links
// answer /party/ with their cached old build, which has no such page and shows
// nothing. So the first worker that knows party links takes over at once instead
// of waiting for the update prompt, and reloads any party page left blank. Later
// updates wait for the prompt as usual.
//
// Browsers may cache this file for a year: rename it when changing it.
const PARTY_LINKS_READY = 'party-links-ready';

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches.has(PARTY_LINKS_READY).then((ready) => {
      if (!ready) self.skipWaiting();
    }),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      if (await caches.has(PARTY_LINKS_READY)) return;
      await caches.open(PARTY_LINKS_READY);
      for (const client of await self.clients.matchAll({ type: 'window' })) {
        const url = new URL(client.url);
        if (!url.pathname.startsWith('/party/')) continue;
        // Safari treats the same URL with a #name as a jump within the page, so
        // change the query to make it load. Not awaited: the load itself waits
        // for this activation.
        url.searchParams.set('updated', '1');
        client.navigate(url.href).catch(() => {});
      }
    })(),
  );
});
