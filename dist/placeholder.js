// The placeholder's use of the bridge: this machine's stations and their sessions, a click asks the door for history;
// signing in to the hub and the stations it knows, through the app.
const list = document.getElementById("stations");
const answer = document.getElementById("answer");
const el = (tag, text) => Object.assign(document.createElement(tag), { textContent: text });

function draw() {
  list.replaceChildren();
  const stations = Object.entries(window.spanwireNative?.stations ?? {});
  if (!stations.length) list.append(el("li", "No station with an open door"));
  for (const [name, st] of stations) {
    const li = el("li", "");
    li.append(el("small", (st.hello?.name ?? name) + (st.hello?.boundary ? " · " + st.hello.boundary : "")));
    if (st.error) li.append(el("small", st.error));
    for (const s of st.sessions) {
      const b = el("button", s.title ?? s.firstRequest ?? s.name);
      b.onclick = async () => {
        const r = await window.spanwireNative
          .request(name, "history", { sessionId: s.sessionId, before: null, limit: 50 })
          .catch((e) => ({ error: String(e) }));
        answer.textContent = r.ok ? `${r.result.entries.length} entries of history, over the local door` : r.error;
      };
      li.append(b);
    }
    list.append(li);
  }
}
window.addEventListener("spanwire:local", draw);
draw();

const signIn = document.getElementById("sign-in");
const hub = document.getElementById("hub");

async function drawHub() {
  const native = window.spanwireNative;
  if (!native) return;
  signIn.textContent = native.hub.signedIn ? "Sign out" : "Sign in";
  if (!native.hub.signedIn) {
    hub.textContent = "Not signed in to the hub";
    return;
  }
  const [me, stations] = await Promise.all([native.hub.request("GET", "/api/v1/me"), native.hub.request("GET", "/api/v1/stations")]).catch(
    (e) => [{ body: { error: String(e) } }, {}],
  );
  const list = stations.body?.stations ?? stations.body;
  const count = Array.isArray(list) ? `${list.length} stations` : "stations unknown";
  hub.textContent = me.body?.error ?? `${me.body?.email ?? "Signed in"}: ${count} on the hub`;
}
signIn.onclick = () => {
  const native = window.spanwireNative;
  hub.textContent = native.hub.signedIn ? "" : "Signing in in your browser…";
  (native.hub.signedIn ? native.hub.signOut() : native.hub.signIn()).catch((e) => (hub.textContent = String(e)));
};
window.addEventListener("spanwire:hub", drawHub);
drawHub();
