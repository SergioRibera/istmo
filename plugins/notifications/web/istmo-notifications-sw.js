/*
 * istmo-notifications service worker.
 *
 * Plain JavaScript, no dependencies. Serve it next to the app's page as
 * `istmo-notifications-sw.js`; the web host registers it. Apps with
 * their own service worker add
 *
 *     importScripts("istmo-notifications-sw.js");
 *
 * to it instead. Only notifications the plugin showed (`data.istmo`)
 * are handled; others are left to the app's own listeners.
 *
 * A click or a close is queued in IndexedDB first, then one window of
 * the app is told to drain the queue: the one a click focused or
 * opened, the focused one for a close; every window only when there is
 * no such window. The page drains the queue when it loads too, so a tap
 * that opened the app reaches it, and with several tabs open each entry
 * reaches exactly one.
 *
 * Push (feature `push-web`): a `push` event carrying the plugin's payload
 * (`istmo.v`, written by istmo-push-sender) is shown when it has a title
 * and queued as a `push` entry for the page's `messages` stream; other
 * pushes are left to the app's listeners. A `pushsubscriptionchange`
 * re-subscribes with the old options and is queued so the page reports
 * the new endpoint.
 */
(function () {
  "use strict";

  const DB_NAME = "istmo-notifications";
  const DB_VERSION = 2;
  const DATA_VERSION = 1;
  const SCHEDULE = "scheduled";
  const QUEUE = "responses";
  /* The previous layout's store, dropped on upgrade. */
  const OLD_SCHEDULE = "schedule";
  const MESSAGE = "istmo.notifications";
  /* Queue entries beyond which push messages are dropped (an app that
   * never opens must not fill the disk). */
  const MAX_QUEUED = 256;
  const ID = /^[A-Za-z0-9._:-]{1,64}$/;

  function ours(notification) {
    const data = notification && notification.data;
    return data && data.istmo === DATA_VERSION ? data : null;
  }

  function openDb() {
    return new Promise(function (resolve, reject) {
      const request = indexedDB.open(DB_NAME, DB_VERSION);
      request.onupgradeneeded = function () {
        const db = request.result;
        if (db.objectStoreNames.contains(OLD_SCHEDULE)) {
          db.deleteObjectStore(OLD_SCHEDULE);
        }
        if (!db.objectStoreNames.contains(SCHEDULE)) {
          db.createObjectStore(SCHEDULE);
        }
        if (!db.objectStoreNames.contains(QUEUE)) {
          db.createObjectStore(QUEUE, { autoIncrement: true });
        }
      };
      request.onsuccess = function () {
        const db = request.result;
        /* Never block a newer version's upgrade. */
        db.onversionchange = function () {
          db.close();
        };
        resolve(db);
      };
      request.onerror = function () {
        reject(request.error);
      };
      /*
       * `blocked` is not a failure: the open completes once the older
       * connection closes (pages close theirs on `versionchange`).
       */
    });
  }

  async function enqueue(entry) {
    const db = await openDb();
    try {
      await new Promise(function (resolve, reject) {
        const tx = db.transaction(QUEUE, "readwrite");
        tx.objectStore(QUEUE).add(entry);
        tx.oncomplete = resolve;
        tx.onerror = function () {
          reject(tx.error);
        };
        tx.onabort = function () {
          reject(tx.error);
        };
      });
    } finally {
      db.close();
    }
  }

  /* The app's windows: same-origin pages inside this worker's scope. */
  async function windows() {
    const all = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    const scope = self.registration.scope;
    return all.filter(function (c) {
      return typeof c.url === "string" && c.url.startsWith(scope);
    });
  }

  /* The window showing `open`, else the focused one, else a visible one, else any. */
  function pick(clients, open) {
    let target = null;
    if (open) {
      try {
        target = new URL(open, self.registration.scope).href;
      } catch (_err) {
        target = null;
      }
    }
    return (
      (target &&
        clients.find(function (c) {
          return c.url === target;
        })) ||
      clients.find(function (c) {
        return c.focused;
      }) ||
      clients.find(function (c) {
        return c.visibilityState === "visible";
      }) ||
      clients[0] ||
      null
    );
  }

  /* Tells `target` to drain, or every window when there is no target. */
  async function drain(target) {
    const message = { istmo: MESSAGE, kind: "drain" };
    if (target) {
      target.postMessage(message);
      return;
    }
    for (const client of await windows()) {
      client.postMessage(message);
    }
  }

  self.addEventListener("notificationclick", function (event) {
    const data = ours(event.notification);
    if (!data) {
      return;
    }
    const action = event.action || "";
    const background =
      action !== "" && Array.isArray(data.background) && data.background.includes(action);
    event.notification.close();
    event.waitUntil(
      (async function () {
        const before = await windows();
        const launched = !background && before.length === 0;
        await enqueue({
          kind: "click",
          id: data.id,
          action: action,
          launched: launched,
          record: data.record,
          push: data.push,
          time: Date.now(),
        }).catch(function (err) {
          console.warn("istmo-notifications: click not queued", err);
        });
        let target = null;
        if (!background) {
          const client = pick(before, data.open);
          if (client) {
            try {
              target = (await client.focus()) || client;
            } catch (_err) {
              /* Focus is best effort; the window still drains. */
              target = client;
            }
          } else if (self.clients.openWindow) {
            /* `null` for a URL outside the origin: then every window drains. */
            target = await self.clients.openWindow(data.open || self.registration.scope);
          }
        }
        await drain(target);
      })()
    );
  });

  /* Adds `entry` unless the queue holds MAX_QUEUED entries already. */
  async function enqueueBounded(entry) {
    const db = await openDb();
    try {
      await new Promise(function (resolve, reject) {
        const tx = db.transaction(QUEUE, "readwrite");
        const store = tx.objectStore(QUEUE);
        const counted = store.count();
        counted.onsuccess = function () {
          if (counted.result < MAX_QUEUED) {
            store.add(entry);
          } else {
            console.warn("istmo-notifications: push queue full, message dropped");
          }
        };
        tx.oncomplete = resolve;
        tx.onerror = function () {
          reject(tx.error);
        };
        tx.onabort = function () {
          reject(tx.error);
        };
      });
    } finally {
      db.close();
    }
  }

  /* The flat string map of a push, or null when it is not the plugin's. */
  function pushMap(event) {
    let map = null;
    try {
      map = event.data ? event.data.json() : null;
    } catch (_err) {
      return null;
    }
    if (!map || typeof map !== "object" || typeof map["istmo.v"] !== "string") {
      return null;
    }
    const out = {};
    for (const key of Object.keys(map)) {
      if (typeof map[key] === "string") {
        out[key] = map[key];
      }
    }
    return out;
  }

  self.addEventListener("push", function (event) {
    const map = pushMap(event);
    if (!map) {
      return;
    }
    event.waitUntil(
      (async function () {
        const title = (map["istmo.title"] || "").trim();
        const id = ID.test(map["istmo.id"] || "") ? map["istmo.id"] : "push-" + Date.now();
        let shown = false;
        if (title) {
          const body = [map["istmo.subtitle"], map["istmo.body"]].filter(Boolean).join("\n");
          const url = map["istmo.url"] || null;
          try {
            await self.registration.showNotification(title, {
              body: body,
              tag: id,
              silent: map["istmo.silent"] === "1",
              data: {
                istmo: DATA_VERSION,
                id: id,
                push: { title: title, url: url, ud: map["istmo.ud"] || null },
                open: url,
              },
            });
            shown = true;
          } catch (err) {
            console.warn("istmo-notifications: pushed notification not shown", err);
          }
        }
        await enqueueBounded({ kind: "push", id: id, map: map, shown: shown, time: Date.now() }).catch(
          function (err) {
            console.warn("istmo-notifications: push not queued", err);
          }
        );
        const shownWindow = (await windows()).find(function (c) {
          return c.focused || c.visibilityState === "visible";
        });
        await drain(shownWindow || null);
      })()
    );
  });

  self.addEventListener("pushsubscriptionchange", function (event) {
    event.waitUntil(
      (async function () {
        const old = event.oldSubscription;
        if (old && old.options && !event.newSubscription) {
          try {
            await self.registration.pushManager.subscribe(old.options);
          } catch (err) {
            console.warn("istmo-notifications: re-subscribe failed", err);
          }
        }
        await enqueueBounded({ kind: "pushsubscriptionchange", time: Date.now() });
        await drain(null);
      })().catch(function (err) {
        console.warn("istmo-notifications: subscription change not queued", err);
      })
    );
  });

  self.addEventListener("notificationclose", function (event) {
    const data = ours(event.notification);
    if (!data) {
      return;
    }
    event.waitUntil(
      (async function () {
        await enqueue({
          kind: "close",
          id: data.id,
          action: "",
          launched: false,
          record: data.record,
          time: Date.now(),
        });
        const shown = (await windows()).find(function (c) {
          return c.focused || c.visibilityState === "visible";
        });
        await drain(shown || null);
      })().catch(function (err) {
        console.warn("istmo-notifications: close not queued", err);
      })
    );
  });
})();
