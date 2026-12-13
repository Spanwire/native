// The placeholder's use of the bridge: this machine's stations and their sessions; a click asks the door for history.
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
