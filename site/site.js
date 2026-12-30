// The site works without this. It only lets pictures move while they are in sight, unless less motion or less data is wanted.
const light = matchMedia("(prefers-color-scheme: light)").matches;
const phone = matchMedia("(max-width: 620px)").matches;
const calm = matchMedia("(prefers-reduced-motion: reduce)").matches || navigator.connection?.saveData;

for (const shot of document.querySelectorAll("[data-film]")) {
  const { film, filmLight, filmPhone, filmPhoneLight } = shot.dataset;
  const file = (phone && light && filmPhoneLight) || (phone && filmPhone) || (light && filmLight) || film;
  const still = shot.querySelector("img");
  const button = document.createElement("button");
  let video, stopped = calm;

  const show = () => {
    const runs = video && !video.paused;
    button.textContent = runs ? "Pause" : "Play";
  };
  const make = () => {
    video = document.createElement("video");
    Object.assign(video, { muted: true, loop: true, playsInline: true, src: file });
    video.setAttribute("aria-label", still.alt);
    // It lies on the picture that it begins with, and is seen from its first frame on.
    video.addEventListener("playing", () => video.classList.add("on"), { once: true });
    for (const what of ["play", "pause"]) video.addEventListener(what, show);
    still.parentElement.append(video);
  };
  const play = () => {
    if (!video) make();
    video.play().catch(show);
  };
  button.type = "button";
  button.addEventListener("click", () => {
    stopped = Boolean(video && !video.paused);
    if (stopped) video.pause(); else play();
  });
  shot.append(button);
  shot.querySelector("a.film")?.remove();
  show();
  new IntersectionObserver(([seen]) => {
    // Its place may have been taken by the board itself.
    if (!shot.contains(still)) return;
    if (!seen.isIntersecting) video?.pause();
    else if (!stopped) play();
  }, { threshold: 0.35 }).observe(shot);
}

// A board that runs in the page itself, only after somebody has asked for it.
for (const place of document.querySelectorAll("[data-live]")) {
  place.querySelector("[data-start]")?.addEventListener("click", event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey) return;
    event.preventDefault();
    const still = place.querySelector("picture");
    place.querySelector("video")?.pause();
    place.querySelector(".shot button")?.remove();
    place.querySelector("figcaption")?.replaceChildren("Everything is computed on your computer.");
    const { width, height } = place.querySelector("img");
    const frame = document.createElement("iframe");
    Object.assign(frame, { src: place.dataset.live, title: "Mintsy with the demo board" });
    frame.style.aspectRatio = `${width} / ${height}`;
    still.replaceWith(frame);
    frame.focus();
    event.currentTarget.remove();
  });
}

// The keys that stand on the buttons.
addEventListener("keydown", event => {
  if (event.ctrlKey || event.metaKey || event.altKey || event.target.closest?.("input:not([type=radio]), textarea, select")) return;
  [...document.querySelectorAll("a[data-key]")].find(one => one.dataset.key === event.key.toLowerCase() && one.offsetParent)?.click();
});
