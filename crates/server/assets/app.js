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
    form.closest(".row").classList.toggle("done", box.checked);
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
