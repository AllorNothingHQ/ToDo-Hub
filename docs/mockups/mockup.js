// Switches between the mockup screens. Not part of the app.
const sections = [...document.querySelectorAll("main > section")];
function show() {
  const id = location.hash.slice(1);
  const current = sections.find((section) => section.id === id) ?? sections[0];
  for (const section of sections) section.hidden = section !== current;
  for (const link of document.querySelector(".side nav").children) {
    const on = link.hash === `#${current.id}`;
    link.classList.toggle("on", on);
    if (on) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
}
addEventListener("hashchange", show);
show();

document.getElementById("theme").addEventListener("click", (event) => {
  event.preventDefault();
  const root = document.documentElement;
  const dark = root.dataset.theme
    ? root.dataset.theme === "dark"
    : matchMedia("(prefers-color-scheme: dark)").matches;
  root.dataset.theme = dark ? "light" : "dark";
});
for (const form of document.forms) form.addEventListener("submit", (event) => event.preventDefault());
for (const button of document.querySelectorAll("[data-view]")) {
  button.addEventListener("click", () => {
    for (const other of document.querySelectorAll("[data-view]")) other.setAttribute("aria-pressed", other === button);
    for (const pane of document.querySelectorAll("[data-pane]")) pane.hidden = pane.dataset.pane !== button.dataset.view;
  });
}

const items = {
  1: [["c2", "New Year lunch"]],
  5: [["c1", "10:30 Dentist"], ["c2", "18:00 Dinner with Sam"], ["todo", "Call the plumber"], ["todo", "Order seed trays"], ["todo", "Choose brackets"]],
  6: [["c3", "09:00 Team planning"], ["todo", "Water the plants"]],
  7: [["todo", "Pick up the parcel"]],
  8: [["c4", "07:45 Train to Riverton"], ["todo", "Pack the charger"]],
  13: [["c3", "09:00 Team planning"]],
  14: [["todo", "Replace the hall light"]],
  20: [["c3", "09:00 Team planning"]],
  23: [["c2", "Grandma's birthday"]],
  27: [["c3", "09:00 Team planning"]],
};
function element(tag, className, text) {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}
const days = document.getElementById("days");
for (let week = 0; week < 5; week++) {
  const row = days.appendChild(document.createElement("tr"));
  for (let weekday = 0; weekday < 7; weekday++) {
    const date = new Date(2027, 0, week * 7 + weekday - 3);
    const inside = date.getMonth() === 0;
    const day = date.getDate();
    const cell = row.appendChild(element("td", inside ? (day === 5 ? "now" : "") : "out"));
    cell.append(element("span", "num", day));
    const list = inside ? (items[day] ?? []) : [];
    for (const [kind, text] of list.slice(0, 3)) {
      const item = cell.appendChild(element("div", `ev ${kind}`));
      item.append(element("b", "", text));
      item.title = text;
    }
    if (list.length > 3) cell.append(element("div", "more", `${list.length - 3} more`));
  }
}

const week = document.getElementById("week");
week.append(element("div", "", ""));
["Mon 4", "Tue 5", "Wed 6", "Thu 7", "Fri 8", "Sat 9", "Sun 10"].forEach((name, index) => week.append(element("div", index === 1 ? "hd now" : "hd", name)));
const blocks = { "All day,1": ["todo", "Order seed trays"], "07:00,4": ["c4", "07:45 Train to Riverton"], "09:00,2": ["c3", "09:00 Team planning"], "10:00,1": ["c1", "10:30 Dentist"], "14:00,1": ["todo", "14:00 Call the plumber"], "18:00,1": ["c2", "18:00 Dinner with Sam"], "All day,3": ["todo", "Pick up the parcel"] };
for (const hour of ["All day", "07:00", "09:00", "10:00", "14:00", "18:00"]) {
  week.append(element("div", "", hour));
  for (let index = 0; index < 7; index++) {
    const cell = week.appendChild(element("div", index === 1 ? "now" : ""));
    const block = blocks[`${hour},${index}`];
    if (!block) continue;
    if (block[0] === "todo") cell.appendChild(element("div", "ev todo")).append(element("b", "", block[1]));
    else cell.append(element("div", `block ${block[0]}`, block[1]));
  }
}
