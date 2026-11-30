// The entry point of the page: it starts the flasher only when the page is the top-level page.

if (window.top !== window.self) {
  // Another site that frames this page could hide it and take the ticks and the clicks of the
  // visitor. GitHub Pages sends no `frame-ancestors` header, and a policy in a `meta` element
  // cannot set it, so the page checks for itself.
  const notice = document.createElement("p");
  notice.className = "notice";
  notice.textContent = "The flasher page cannot run inside a frame. ";
  const link = document.createElement("a");
  link.href = `${location.origin}${location.pathname}`;
  link.target = "_blank";
  link.rel = "noopener";
  link.textContent = "Open it in its own tab.";
  notice.append(link);
  document.body.replaceChildren(notice);
} else {
  await import("./flasher.js");
}
