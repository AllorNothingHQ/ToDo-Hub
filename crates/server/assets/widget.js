// The widget: links and "Open" go to the main window, and the list is read again now and then.
const post = (action, data) =>
  fetch(action, {
    method: "POST",
    body: new URLSearchParams(data),
    headers: { "X-AoN-Request": "1" },
    redirect: "manual",
  });

document.addEventListener("click", (event) => {
  const link = event.target.closest("a[href^='/']");
  if (!link) return;
  event.preventDefault();
  // The main window has no business going "back" to the widget.
  const to = new URL(link.href);
  to.searchParams.delete("back");
  post("/widget/open", { path: to.pathname + to.search });
});

document.addEventListener("submit", (event) => {
  if (event.target.getAttribute("action") !== "/widget/open") return;
  event.preventDefault();
  post("/widget/open", new FormData(event.target));
});

const CONTROLS = "a, button, input:not([type=hidden]), summary";
const named = (element) => element.getAttribute("aria-label") ?? element.textContent;

let looking = false;
const look = async () => {
  if (looking) return;
  looking = true;
  try {
    const answer = await fetch("/widget", { redirect: "manual", cache: "no-store" });
    if (!answer.ok) return;
    const page = new DOMParser().parseFromString(await answer.text(), "text/html");
    const theme = page.documentElement.dataset.theme;
    if (theme) document.documentElement.dataset.theme = theme;
    else delete document.documentElement.dataset.theme;
    // Claimed just now: the whole page is another one.
    if (!document.querySelector("header") !== !page.querySelector("header")) {
      location.reload();
      return;
    }
    for (const selector of ["#list", "footer"]) {
      const here = document.querySelector(selector);
      const there = page.querySelector(selector);
      if (!here || !there || here.dataset.seen === there.innerHTML) continue;
      // The keyboard stays where it was.
      const focused = here.contains(document.activeElement) ? document.activeElement : null;
      const place = focused ? [...here.querySelectorAll(CONTROLS)].indexOf(focused) : -1;
      const name = focused ? named(focused) : "";
      const scrolled = here.scrollTop;
      here.innerHTML = there.innerHTML;
      here.dataset.seen = there.innerHTML;
      here.scrollTop = scrolled;
      if (focused) {
        const all = [...here.querySelectorAll(CONTROLS)];
        (all.find((element) => named(element) === name) ?? all[Math.min(place, all.length - 1)])?.focus();
      }
    }
  } catch {
    // The next look tries again.
  } finally {
    looking = false;
  }
};
for (const selector of ["#list", "footer"]) {
  const part = document.querySelector(selector);
  if (part) part.dataset.seen = part.innerHTML;
}
setInterval(look, 10000);
document.addEventListener("visibilitychange", () => !document.hidden && look());
