// Ticks without reloading, so a done row stays until the page is left.
document.addEventListener("change", async (event) => {
  const box = event.target;
  const form = box.closest("form.tick");
  if (!form) return;
  const data = new URLSearchParams(new FormData(form));
  data.set("done", box.checked ? "1" : "0");
  box.disabled = true;
  try {
    const answer = await fetch(form.action, {
      method: "POST",
      body: data,
      headers: { "X-AoN-Request": "1" },
      redirect: "manual",
    });
    if (answer.status !== 204) throw new Error(`status ${answer.status}`);
    // A vault tick waits for the PC; the page says so.
    if (form.hasAttribute("data-reload")) location.reload();
    else form.closest(".row").classList.toggle("done", box.checked);
  } catch {
    box.checked = !box.checked;
    alert("That was not saved. Reload the page and try again.");
  } finally {
    box.disabled = false;
  }
});

document.addEventListener("submit", (event) => {
  const question = event.target.dataset.confirm;
  if (question && !confirm(question)) event.preventDefault();
});

document.addEventListener("change", (event) => {
  if (event.target.matches("form.find select, form.choice input, form.choice select")) event.target.form.submit();
});

// Reloads when a change arrives from another computer, but never over something being typed.
const typing = () => {
  if (document.activeElement?.matches("input:not([type=checkbox]), textarea, select")) return true;
  return [...document.querySelectorAll("input:not([type=hidden], [type=checkbox]), textarea")].some(
    (field) => field.value !== field.defaultValue,
  );
};

if (document.querySelector(".shell")) {
  let shown;
  const look = async () => {
    try {
      const answer = await fetch("/version", { redirect: "manual", cache: "no-store" });
      if (!answer.ok) return;
      const now = await answer.json();
      const line = document.querySelector(".side .sync");
      if (line && now.sync) line.textContent = now.sync;
      const version = `${now.version} ${now.calendars}`;
      shown ??= version;
      if (version !== shown && !typing()) location.reload();
    } catch {
      // Not reachable right now: the next look tries again.
    }
  };
  look();
  setInterval(look, 3000);
}
