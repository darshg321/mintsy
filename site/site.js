// The site works without this. It only turns pictures into short clips when they are in sight, unless less motion is wanted.
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const light = matchMedia("(prefers-color-scheme: light)");
const phone = matchMedia("(max-width: 620px)");

for (const shot of document.querySelectorAll("[data-film]")) {
  const picture = shot.querySelector("picture");
  const link = shot.querySelector("a.film");
  const say = document.createElement("button");
  let film;
  const file = () => {
    const wanted = [phone.matches && light.matches && "filmPhoneLight", phone.matches && "filmPhone", light.matches && "filmLight", "film"];
    return shot.dataset[wanted.find(name => name && shot.dataset[name])];
  };
  const make = () => {
    const still = picture.querySelector("img");
    film = document.createElement("video");
    Object.assign(film, { muted: true, loop: true, playsInline: true, width: still.width, height: still.height, poster: still.currentSrc });
    film.setAttribute("aria-label", still.alt);
    for (const [kind, type] of [["webm", "video/webm"], ["mp4", "video/mp4"]]) {
      const source = document.createElement("source");
      Object.assign(source, { src: `${file()}.${kind}`, type });
      film.append(source);
    }
    film.addEventListener("playing", () => picture.replaceWith(film), { once: true });
  };
  const show = () => {
    const runs = film && !film.paused;
    say.textContent = runs ? "Pause" : "Play";
    shot.classList.toggle("still", !runs);
  };
  const play = () => { if (!film) { make(); for (const what of ["play", "pause"]) film.addEventListener(what, show); } film.play().catch(show); };
  let stopped = calm.matches;
  say.type = "button";
  say.addEventListener("click", () => { stopped = film && !film.paused; stopped ? film.pause() : play(); });
  shot.append(say);
  link?.remove();
  show();
  new IntersectionObserver(([seen]) => {
    if (seen.isIntersecting && !stopped) play();
    else if (!seen.isIntersecting) film?.pause();
  }, { threshold: 0.35 }).observe(shot);
}

// Copying a command with one click.
for (const place of document.querySelectorAll("[data-copy]")) {
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "Copy";
  button.addEventListener("click", async () => {
    await navigator.clipboard.writeText(place.dataset.copy || place.textContent.trim());
    button.textContent = "Copied";
    setTimeout(() => { button.textContent = "Copy"; }, 1500);
  });
  place.after(button);
}

// A board that runs in the page itself, only after somebody has asked for it.
for (const place of document.querySelectorAll("[data-live]")) {
  place.querySelector("a.button").addEventListener("click", event => {
    event.preventDefault();
    const still = place.querySelector("picture");
    const frame = document.createElement("iframe");
    Object.assign(frame, { src: place.dataset.live, title: "boardsim with the demo board" });
    frame.style.aspectRatio = `${still.firstElementChild.getAttribute("width")} / ${still.firstElementChild.getAttribute("height")}`;
    still.replaceWith(frame);
    frame.focus();
    event.currentTarget.remove();
  });
}
