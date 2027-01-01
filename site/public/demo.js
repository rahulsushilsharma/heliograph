// The two screens in the hero, and the copy button.
const demo = document.querySelector("#demo");
const devices = demo.querySelector(".devices");
const slider = demo.querySelector("#position");
const WIDTH = 0.46; // Of the window, in screen widths. Same as --w.

const range = () => (demo.dataset.mode === "extend" ? 2 : 1) - WIDTH;
const show = () => demo.style.setProperty("--x", (slider.value / 100) * range());

demo.querySelector(".controls").hidden = false;
slider.step = "any";
show();
slider.addEventListener("input", () => { stop(); show(); });
for (const radio of demo.querySelectorAll("[name=mode]")) {
  // Browsers restore the choice after a reload.
  if (radio.checked) demo.dataset.mode = radio.value;
  radio.addEventListener("change", () => {
    stop();
    demo.dataset.mode = radio.value;
    show();
  });
}
show();

let drag = null;
devices.addEventListener("pointerdown", (e) => {
  if (!e.target.closest(".window")) return;
  stop();
  const screen = e.target.closest(".screen").clientWidth;
  drag = { from: e.clientX, value: Number(slider.value), screen };
  devices.setPointerCapture(e.pointerId);
  e.preventDefault();
});
devices.addEventListener("pointermove", (e) => {
  if (!drag) return;
  slider.value = drag.value + ((e.clientX - drag.from) / drag.screen / range()) * 100;
  show();
});
for (const end of ["pointerup", "pointercancel"]) devices.addEventListener(end, () => { drag = null; });

// Once, on load: the window crosses to the other screen, which shows what the page is about.
let frame = 0;
function stop() { cancelAnimationFrame(frame); }
if (demo.dataset.mode === "extend" && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
  const began = performance.now() + 500;
  const step = (now) => {
    const t = Math.min(1, Math.max(0, (now - began) / 1800));
    slider.value = 8 + 42 * (1 - (1 - t) ** 3);
    show();
    if (t < 1) frame = requestAnimationFrame(step);
  };
  frame = requestAnimationFrame(step);
}

// The commands for each system. The README has the same ones.
const RELEASE = "https://github.com/rahulsushilsharma/heliograph/releases/latest/download/heliograph-linux-x86_64";
const ARCHIVE = `\n\ncurl -LO ${RELEASE}.tar.gz\ntar xzf heliograph-linux-x86_64.tar.gz\ncd heliograph-linux-x86_64\n./heliograph-app`;
const COMMANDS = {
  deb: `curl -LO ${RELEASE}.deb\nsudo apt install ./heliograph-linux-x86_64.deb`,
  fedora: "sudo dnf install --allowerasing pipewire-gstreamer \\\n  gstreamer1-plugins-base \\\n  gstreamer1-plugins-bad-free \\\n  gstreamer1-plugin-openh264 openh264" + ARCHIVE,
  arch: "sudo pacman -S gst-plugin-pipewire \\\n  gst-plugins-base \\\n  gst-plugins-bad \\\n  gst-plugin-va" + ARCHIVE,
};
const system = document.querySelector("#system");
const pick = () => { document.querySelector("#commands code").textContent = COMMANDS[system.value]; };
system.addEventListener("change", pick);
document.querySelector(".system").hidden = false;
pick(); // The browser may remember an earlier choice.

const copy = document.querySelector("#copy");
const copied = document.querySelector("#copied");
copy.hidden = !navigator.clipboard;
copy.addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(document.querySelector("#commands").textContent);
    copied.textContent = "Copied";
  } catch {
    copied.textContent = "Could not copy. Select the text instead.";
  }
  setTimeout(() => { copied.textContent = ""; }, 4000);
});
