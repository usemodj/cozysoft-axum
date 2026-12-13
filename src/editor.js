(function () {
  "use strict";

  /* ---------- Markdown -> DOM (only a safe subset of tags is ever produced) ---------- */

  var SAFE_LINK = /^(https?:\/\/|mailto:)/i;
  var SAFE_IMAGE = /^\/software\/images\/[0-9a-f]{32}\.(png|jpg|gif|webp|svg)$/;
  var EXTERNAL_IMAGE = /^https:\/\/[^\s"<>()]+$/;
  var externalImages = false; // set per editor (data-external-images) before converting

  function imageOk(src) {
    return SAFE_IMAGE.test(src) || (externalImages && src.length <= 2000 && EXTERNAL_IMAGE.test(src));
  }
  var SAFE_ATTACHMENT = /^\/software\/attachments\/[0-9a-f]{32}\/[^\/\s]+$/;
  var INLINE_SOURCE =
    "\\\\([\\\\`*_{}\\[\\]()#+\\-.!|~<>])" + // 1 escaped char
    "|`([^`]+)`" + // 2 code
    "|!\\[([^\\]]*)\\]\\(([^)\\s]+)\\)" + // 3,4 image
    "|\\[([^\\]]+)\\]\\(([^)\\s]+)\\)" + // 5,6 link
    "|\\*\\*(.+?)\\*\\*" + // 7 bold
    "|__(.+?)__" + // 8 bold
    "|~~(.+?)~~" + // 9 strike
    "|\\*([^*\\s](?:.*?[^*\\s\\\\])?)\\*" + // 10 italic
    "|\\b_([^_\\s](?:.*?[^_\\s])?)_\\b"; // 11 italic
  var LIST = /^(\s*)([-*+]|\d+\.)\s+(.*)$/;
  var TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

  function el(tag, parent, text) {
    var node = document.createElement(tag);
    if (text) node.textContent = text;
    if (parent) parent.appendChild(node);
    return node;
  }

  function text(parent, value) {
    parent.appendChild(document.createTextNode(value));
  }

  function inlineInto(parent, source) {
    var re = new RegExp(INLINE_SOURCE, "g");
    var last = 0, m;
    while ((m = re.exec(source))) {
      if (m.index > last) text(parent, source.slice(last, m.index));
      if (m[1] !== undefined) text(parent, m[1]);
      else if (m[2] !== undefined) el("code", parent, m[2]);
      else if (m[4] !== undefined) {
        if (imageOk(m[4])) {
          var img = el("img", parent);
          img.src = m[4];
          img.alt = m[3];
        } else text(parent, m[3]);
      } else if (m[6] !== undefined) {
        var a = el("a", parent);
        a.href = SAFE_LINK.test(m[6]) || SAFE_ATTACHMENT.test(m[6]) ? m[6] : "#";
        inlineInto(a, m[5]);
      } else if (m[7] !== undefined) inlineInto(el("strong", parent), m[7]);
      else if (m[8] !== undefined) inlineInto(el("strong", parent), m[8]);
      else if (m[9] !== undefined) inlineInto(el("s", parent), m[9]);
      else if (m[10] !== undefined) inlineInto(el("em", parent), m[10]);
      else if (m[11] !== undefined) inlineInto(el("em", parent), m[11]);
      last = re.lastIndex;
    }
    if (last < source.length) text(parent, source.slice(last));
  }

  function paragraphInto(parent, lines) {
    var p = el("p", parent);
    lines.forEach(function (line, i) {
      var hard = /(\\| {2,})$/.test(line) && i < lines.length - 1;
      inlineInto(p, line.replace(/(\\| {2,})$/, hard ? "" : "$1").trim());
      if (hard) el("br", p);
      else if (i < lines.length - 1) text(p, " ");
    });
  }

  function splitCells(line) {
    var inner = line.trim().replace(/^\|/, "").replace(/\|$/, "");
    return inner.split(/(?<!\\)\|/).map(function (c) { return c.trim().replace(/\\\|/g, "|"); });
  }

  function isTableStart(lines, i) {
    return i + 1 < lines.length && lines[i].indexOf("|") >= 0 &&
      lines[i + 1].indexOf("|") >= 0 && TABLE_RULE.test(lines[i + 1]);
  }

  function parseTable(lines, i, parent) {
    var table = el("table", parent);
    var head = el("tr", el("thead", table));
    splitCells(lines[i]).forEach(function (c) { inlineInto(el("th", head), c); });
    var body = el("tbody", table);
    i += 2;
    while (i < lines.length && lines[i].trim() && lines[i].indexOf("|") >= 0) {
      var row = el("tr", body);
      splitCells(lines[i]).forEach(function (c) { inlineInto(el("td", row), c); });
      i++;
    }
    return i;
  }

  function parseList(lines, i, parent) {
    var first = LIST.exec(lines[i]);
    var base = first[1].length, ordered = /\d/.test(first[2]);
    var list = el(ordered ? "ol" : "ul", parent), li = null;
    while (i < lines.length) {
      var m = LIST.exec(lines[i]);
      if (!m || m[1].length < base) break;
      if (m[1].length > base) {
        if (!li) break;
        i = parseList(lines, i, li);
        continue;
      }
      if (/\d/.test(m[2]) !== ordered) break;
      li = el("li", list);
      inlineInto(li, m[3]);
      i++;
    }
    return i;
  }

  function startsBlock(line) {
    return /^```/.test(line) || /^#{1,6}\s/.test(line) || /^\s{0,3}>/.test(line) ||
      LIST.test(line) || /^\s{0,3}([-*_])(\s*\1){2,}\s*$/.test(line);
  }

  function parseBlocks(lines, parent) {
    var i = 0, m;
    while (i < lines.length) {
      var line = lines[i];
      if (/^\s*$/.test(line)) { i++; continue; }
      if ((m = /^```(\S*)\s*$/.exec(line))) {
        var buf = [];
        i++;
        while (i < lines.length && !/^```\s*$/.test(lines[i])) buf.push(lines[i++]);
        i++;
        var code = el("code", el("pre", parent), buf.join("\n"));
        if (m[1]) code.setAttribute("data-lang", m[1]);
        continue;
      }
      if ((m = /^(#{1,6})\s+(.*)$/.exec(line))) {
        inlineInto(el("h" + m[1].length, parent), m[2].trim());
        i++;
        continue;
      }
      if (/^\s{0,3}([-*_])(\s*\1){2,}\s*$/.test(line)) { el("hr", parent); i++; continue; }
      if (/^\s{0,3}>/.test(line)) {
        var quote = [];
        while (i < lines.length && /^\s{0,3}>/.test(lines[i])) quote.push(lines[i++].replace(/^\s{0,3}>\s?/, ""));
        parseBlocks(quote, el("blockquote", parent));
        continue;
      }
      if (isTableStart(lines, i)) { i = parseTable(lines, i, parent); continue; }
      if (LIST.test(line)) { i = parseList(lines, i, parent); continue; }
      var para = [lines[i++]];
      while (i < lines.length && !/^\s*$/.test(lines[i]) && !startsBlock(lines[i]) && !isTableStart(lines, i)) para.push(lines[i++]);
      paragraphInto(parent, para);
    }
  }

  function mdToDom(markdown, root) {
    root.textContent = "";
    parseBlocks(markdown.replace(/\r\n?/g, "\n").split("\n"), root);
    if (!root.firstChild) el("br", el("p", root));
  }

  /* ---------- DOM -> Markdown ---------- */

  var BLOCK_TAGS = /^(P|DIV|H[1-6]|UL|OL|PRE|BLOCKQUOTE|TABLE|HR)$/;

  function escapeText(value) {
    return value
      .replace(/\u00a0/g, " ")
      .replace(/[\\`*~\[\]]/g, "\\$&")
      .replace(/(^|[^A-Za-z0-9])_|_([^A-Za-z0-9]|$)/g, function (all) { return all.replace("_", "\\_"); });
  }

  function escapeLead(line) {
    return line
      .replace(/^(#{1,6})(\s)/, "\\$1$2")
      .replace(/^([-+])(\s)/, "\\$1$2")
      .replace(/^(\d+)\.(\s)/, "$1\\.$2")
      .replace(/^>/, "\\>");
  }

  function wrap(inner, mark) {
    var m = /^(\s*)([\s\S]*?)(\s*)$/.exec(inner);
    return m[2] ? m[1] + mark + m[2] + mark + m[3] : inner;
  }

  function inlineMd(node) {
    var out = "";
    for (var c = node.firstChild; c; c = c.nextSibling) {
      if (c.nodeType === 3) { out += escapeText(c.nodeValue); continue; }
      if (c.nodeType !== 1) continue;
      var tag = c.tagName;
      if (tag === "BR") { if (c.nextSibling) out += "\\\n"; }
      else if (tag === "STRONG" || tag === "B") out += wrap(inlineMd(c), "**");
      else if (tag === "EM" || tag === "I") out += wrap(inlineMd(c), "*");
      else if (tag === "S" || tag === "STRIKE" || tag === "DEL") out += wrap(inlineMd(c), "~~");
      else if (tag === "CODE") out += c.textContent ? "`" + c.textContent.replace(/`/g, "'") + "`" : "";
      else if (tag === "A") {
        var href = c.getAttribute("href") || "";
        var label = inlineMd(c);
        out += SAFE_LINK.test(href) || SAFE_ATTACHMENT.test(href) ? "[" + label + "](" + href + ")" : label;
      } else if (tag === "IMG") {
        var src = c.getAttribute("src") || "";
        if (imageOk(src)) out += "![" + (c.getAttribute("alt") || "").replace(/[\[\]()]/g, "") + "](" + src + ")";
      } else if (tag === "UL" || tag === "OL") { /* handled by listMd */ }
      else {
        out += inlineMd(c);
        if ((tag === "P" || tag === "DIV") && c.nextSibling) out += "\\\n";
      }
    }
    return out;
  }

  function listMd(list, depth) {
    var lines = [], index = 1, pad = new Array(depth + 1).join("    ");
    for (var li = list.firstChild; li; li = li.nextSibling) {
      if (li.nodeType !== 1 || li.tagName !== "LI") continue;
      var marker = list.tagName === "OL" ? index++ + ". " : "- ";
      lines.push(pad + marker + escapeLead(inlineMd(li).trim()).replace(/\n/g, "\n" + pad + "  "));
      for (var n = li.firstChild; n; n = n.nextSibling) {
        if (n.nodeType === 1 && (n.tagName === "UL" || n.tagName === "OL")) lines.push(listMd(n, depth + 1));
      }
    }
    return lines.join("\n");
  }

  function tableMd(table) {
    var rows = [];
    Array.prototype.forEach.call(table.rows, function (row) {
      rows.push(Array.prototype.map.call(row.cells, function (cell) {
        return inlineMd(cell).trim().replace(/\n/g, " ").replace(/\|/g, "\\|");
      }));
    });
    if (!rows.length) return "";
    var width = rows[0].length;
    var line = function (cells) {
      while (cells.length < width) cells.push("");
      return "| " + cells.join(" | ") + " |";
    };
    var rule = "|" + new Array(width + 1).join(" --- |");
    return [line(rows[0]), rule].concat(rows.slice(1).map(line)).join("\n");
  }

  function blockMd(node) {
    var tag = node.tagName;
    if (/^H[1-6]$/.test(tag)) return new Array(+tag[1] + 1).join("#") + " " + inlineMd(node).trim();
    if (tag === "HR") return "---";
    if (tag === "PRE") {
      var body = node.textContent.replace(/\n$/, "");
      var code = node.querySelector("code");
      var lang = code && code.getAttribute("data-lang") || "";
      return "```" + lang + "\n" + body + "\n```";
    }
    if (tag === "BLOCKQUOTE") {
      return childBlocks(node).join("\n\n").split("\n").map(function (l) { return "> " + l; }).join("\n");
    }
    if (tag === "UL" || tag === "OL") return listMd(node, 0);
    if (tag === "TABLE") return tableMd(node);
    for (var c = node.firstChild; c; c = c.nextSibling) {
      if (c.nodeType === 1 && BLOCK_TAGS.test(c.tagName)) return childBlocks(node).join("\n\n");
    }
    return escapeLead(inlineMd(node).trim());
  }

  function childBlocks(parent) {
    var out = [], run = [];
    var flush = function () {
      if (!run.length) return;
      var holder = document.createElement("div");
      run.forEach(function (n) { holder.appendChild(n.cloneNode(true)); });
      var md = escapeLead(inlineMd(holder).trim());
      if (md) out.push(md);
      run = [];
    };
    for (var c = parent.firstChild; c; c = c.nextSibling) {
      if (c.nodeType === 1 && BLOCK_TAGS.test(c.tagName)) {
        flush();
        var md = blockMd(c);
        if (md) out.push(md);
      } else run.push(c);
    }
    flush();
    return out;
  }

  function domToMd(root) {
    return childBlocks(root).join("\n\n").replace(/\n{3,}/g, "\n\n").trim();
  }

  window.CozyMarkdown = { mdToDom: mdToDom, domToMd: domToMd };

  /* ---------- Editor UI ---------- */

  var sourceActions = [
    { label: "H", title: "제목", line: "## " },
    { label: "B", title: "굵게", wrap: ["**", "**", "굵은 글씨"], style: "font-weight:800" },
    { label: "I", title: "기울임", wrap: ["*", "*", "기울임"], style: "font-style:italic" },
    { label: "S", title: "취소선", wrap: ["~~", "~~", "취소선"], style: "text-decoration:line-through" },
    { label: "코드", title: "인라인 코드", wrap: ["`", "`", "code"] },
    { label: "{ }", title: "코드 블록", wrap: ["```\n", "\n```", "code"] },
    { label: "링크", title: "링크", link: true },
    { label: "• 목록", title: "글머리 목록", line: "- " },
    { label: "1. 목록", title: "번호 목록", line: "1. " },
    { label: "❝", title: "인용", line: "> " },
    { label: "표", title: "표", insert: "\n| 제목 | 제목 |\n| --- | --- |\n| 내용 | 내용 |\n" },
    { label: "―", title: "구분선", insert: "\n---\n" }
  ];

  function applySource(area, action) {
    var start = area.selectionStart, end = area.selectionEnd, value = area.value;
    var selected = value.slice(start, end);
    var before = value.slice(0, start), after = value.slice(end);
    var insertion, from, to;

    if (action.wrap) {
      var inner = selected || action.wrap[2];
      insertion = action.wrap[0] + inner + action.wrap[1];
      from = start + action.wrap[0].length;
      to = from + inner.length;
    } else if (action.link) {
      var label = selected || "링크 텍스트";
      insertion = "[" + label + "](https://)";
      from = start + label.length + 3;
      to = from + 8;
    } else if (action.line) {
      var lineStart = before.lastIndexOf("\n") + 1;
      var block = value.slice(lineStart, end).split("\n").map(function (line, i) {
        return (action.line === "1. " ? i + 1 + ". " : action.line) + line;
      }).join("\n");
      area.value = value.slice(0, lineStart) + block + after;
      area.focus();
      area.setSelectionRange(lineStart, lineStart + block.length);
      return;
    } else {
      insertion = action.insert;
      from = to = start + insertion.length;
    }

    area.value = before + insertion + after;
    area.focus();
    area.setSelectionRange(from, to);
  }

  // Resolves with the uploaded image URL.
  var MAX_IMAGE = 5 * 1024 * 1024;

  // Large screenshots are scaled down and re-encoded (WebP keeps transparency) before upload.
  function shrinkImage(file) {
    if (file.type === "image/svg+xml" || /\.svg$/i.test(file.name)) {
      return file.size <= MAX_IMAGE
        ? Promise.resolve(file)
        : Promise.reject(new Error("SVG 이미지는 5MB 이하여야 합니다."));
    }
    if (file.size <= MAX_IMAGE - 64 * 1024 || file.type === "image/gif") return Promise.resolve(file);
    return new Promise(function (resolve, reject) {
      var url = URL.createObjectURL(file), img = new Image();
      img.onload = function () {
        URL.revokeObjectURL(url);
        var scale = Math.min(1, 2560 / Math.max(img.naturalWidth, img.naturalHeight));
        var canvas = document.createElement("canvas");
        canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
        canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
        canvas.getContext("2d").drawImage(img, 0, 0, canvas.width, canvas.height);
        canvas.toBlob(function (blob) {
          if (!blob || blob.size > MAX_IMAGE - 64 * 1024) return reject(new Error("이미지가 너무 큽니다. 5MB 이하로 줄여 주세요."));
          resolve(new File([blob], file.name.replace(/\.[^.]+$/, "") + ".webp", { type: "image/webp" }));
        }, "image/webp", 0.85);
      };
      img.onerror = function () { URL.revokeObjectURL(url); reject(new Error("이미지를 읽을 수 없습니다.")); };
      img.src = url;
    });
  }

  function uploadImage(area, original) {
    var token = area.form && area.form.querySelector("input[name=csrf]");
    if (!token) return Promise.reject(new Error("로그인이 필요합니다."));
    return shrinkImage(original).then(function (file) {
      var data = new FormData();
      data.append("image", file);
      return fetch(area.getAttribute("data-image-upload"), {
        method: "POST",
        headers: { "X-CSRF-Token": token.value },
        body: data,
        credentials: "same-origin"
      });
    }).then(function (response) {
      if (!response.ok) {
        return response.text().then(function (html) {
          var message = new DOMParser().parseFromString(html, "text/html").body.textContent;
          throw new Error(message.trim().split("\n")[0] || "업로드 실패");
        });
      }
      return response.json();
    }).then(function (result) { return result.url; });
  }

  function readError(response) {
    return response.text().then(function (html) {
      var message = new DOMParser().parseFromString(html, "text/html").body.textContent;
      throw new Error(message.trim().split("\n")[0] || "업로드 실패");
    });
  }

  function formatSize(bytes) {
    var units = ["B", "KB", "MB", "GB"], i = 0;
    while (bytes >= 1024 && i < units.length - 1) { bytes /= 1024; i++; }
    return i === 0 ? bytes + " B" : bytes.toFixed(1) + " " + units[i];
  }

  function encodePathPart(value) {
    return encodeURIComponent(value).replace(/[!'()*~]/g, function (c) {
      return "%" + c.charCodeAt(0).toString(16).toUpperCase();
    });
  }

  // Resolves with { url, label } for a non-image attachment.
  function uploadAttachment(area, file) {
    var token = area.form && area.form.querySelector("input[name=csrf]");
    if (!token) return Promise.reject(new Error("로그인이 필요합니다."));
    var data = new FormData();
    data.append("file", file);
    var endpoint = area.getAttribute("data-image-upload").replace(/images$/, "attachments");
    return fetch(endpoint, {
      method: "POST",
      headers: { "X-CSRF-Token": token.value },
      body: data,
      credentials: "same-origin"
    }).then(function (response) {
      return response.ok ? response.json() : readError(response);
    }).then(function (result) {
      var name = file.name.replace(/[\[\]\/\\"<>:|?*\u0000-\u001f]/g, "").trim() || "download";
      return {
        url: "/software/attachments/" + result.id + "/" + encodePathPart(name),
        label: "📎 " + name + " (" + formatSize(result.size) + ")"
      };
    });
  }

  function imageAlt(file) {
    return file.name.replace(/\.[^.]+$/, "").replace(/[\[\]()]/g, "") || "이미지";
  }

  function imageFile(files) {
    for (var i = 0; files && i < files.length; i++) {
      if (/^image\//.test(files[i].type) || /\.svg$/i.test(files[i].name)) return files[i];
    }
    return null;
  }

  function button(bar, label, title, style, onClick) {
    var b = document.createElement("button");
    b.type = "button";
    b.className = "md-button";
    b.textContent = label;
    b.title = title;
    b.setAttribute("aria-label", title);
    if (style) b.style.cssText = style;
    // mousedown must not steal the selection from the editing surface
    b.addEventListener("mousedown", function (e) { e.preventDefault(); });
    b.addEventListener("click", onClick);
    bar.appendChild(b);
    return b;
  }

  function makeBar(label) {
    var bar = document.createElement("div");
    bar.className = "md-toolbar";
    bar.setAttribute("role", "toolbar");
    bar.setAttribute("aria-label", label);
    return bar;
  }

  function pickImage(onFile) {
    var input = document.createElement("input");
    input.type = "file";
    input.accept = "image/png,image/jpeg,image/gif,image/webp,image/svg+xml,.svg";
    input.addEventListener("change", function () { if (input.files[0]) onFile(input.files[0]); });
    input.click();
  }

  function pickFile(onFile) {
    var input = document.createElement("input");
    input.type = "file";
    input.addEventListener("change", function () { if (input.files[0]) onFile(input.files[0]); });
    input.click();
  }

  function promptImageUrl() {
    var url = (prompt("이미지 주소 (https://…)", "https://") || "").trim();
    if (!url) return "";
    if (url.length > 2000 || !EXTERNAL_IMAGE.test(url)) {
      alert("https:// 로 시작하는 이미지 주소만 사용할 수 있습니다.");
      return "";
    }
    return url;
  }

  function escapeHtml(value) {
    return value.replace(/[&<>"]/g, function (c) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c];
    });
  }

  function mount(area) {
    var canUpload = !!area.getAttribute("data-image-upload");
    var external = area.hasAttribute("data-external-images");
    var required = area.required;
    var maxLength = area.maxLength > 0 ? area.maxLength : 0;

    // --- source (raw markdown) mode toolbar ---
    var sourceBar = makeBar("마크다운 서식");
    var sourceList = sourceActions.slice();
    if (canUpload) {
      sourceList.splice(7, 0, { label: "🖼 이미지", title: "이미지 업로드", image: true });
      sourceList.splice(8, 0, { label: "📎 파일", title: "파일 첨부", attach: true });
    }
    if (external) sourceList.splice(7, 0, { label: "🌐 이미지 주소", title: "외부 이미지 주소 삽입", url: true });
    sourceList.forEach(function (action) {
      button(sourceBar, action.label, action.title, action.style, function () {
        if (action.url) {
          var link = promptImageUrl();
          if (link) area.setRangeText("![이미지](" + link + ")", area.selectionStart, area.selectionEnd, "end");
          area.focus();
          return;
        }
        if (action.attach) {
          return pickFile(function (file) {
            var placeholder = "[업로드 중...]()";
            area.setRangeText(placeholder, area.selectionStart, area.selectionEnd, "end");
            uploadAttachment(area, file).then(function (r) {
              area.value = area.value.replace(placeholder, "[" + r.label + "](" + r.url + ")");
            }).catch(function (error) {
              area.value = area.value.replace(placeholder, "");
              alert("파일 업로드 실패: " + error.message);
            });
          });
        }
        if (!action.image) return applySource(area, action);
        pickImage(function (file) {
          var placeholder = "![업로드 중...]()";
          area.setRangeText(placeholder, area.selectionStart, area.selectionEnd, "end");
          uploadImage(area, file).then(function (url) {
            area.value = area.value.replace(placeholder, "![" + imageAlt(file) + "](" + url + ")");
          }).catch(function (error) {
            area.value = area.value.replace(placeholder, "");
            alert("이미지 업로드 실패: " + error.message);
          });
        });
      });
    });
    var toWysiwyg = button(sourceBar, "편집기 보기", "서식 편집기로 전환", "margin-left:auto", function () { setMode(true); });

    // --- WYSIWYG mode ---
    var bar = makeBar("서식 편집");
    var surface = document.createElement("div");
    surface.className = "md-surface";
    surface.contentEditable = "true";
    surface.setAttribute("role", "textbox");
    surface.setAttribute("aria-multiline", "true");
    surface.setAttribute("aria-label", "내용 편집");

    function exec(command, value) {
      surface.focus();
      document.execCommand(command, false, value || null);
      sync();
    }

    function currentBlockTag() {
      var sel = window.getSelection();
      var node = sel.anchorNode;
      while (node && node !== surface) {
        if (node.nodeType === 1 && /^(H[1-6]|PRE|BLOCKQUOTE)$/.test(node.tagName)) return node.tagName;
        node = node.parentNode;
      }
      return "";
    }

    function toggleBlock(tag) {
      exec("formatBlock", currentBlockTag() === tag.toUpperCase() ? "p" : tag);
    }

    function insertHtml(html) {
      exec("insertHTML", html);
    }

    function selectionText() {
      return window.getSelection().toString();
    }

    var actions = [
      { label: "H2", title: "제목", run: function () { toggleBlock("h2"); } },
      { label: "H3", title: "소제목", run: function () { toggleBlock("h3"); } },
      { label: "B", title: "굵게 (Ctrl+B)", style: "font-weight:800", run: function () { exec("bold"); } },
      { label: "I", title: "기울임 (Ctrl+I)", style: "font-style:italic", run: function () { exec("italic"); } },
      { label: "S", title: "취소선", style: "text-decoration:line-through", run: function () { exec("strikeThrough"); } },
      { label: "코드", title: "인라인 코드", run: function () {
        insertHtml("<code>" + escapeHtml(selectionText() || "code") + "</code>&nbsp;");
      } },
      { label: "{ }", title: "코드 블록", run: function () { toggleBlock("pre"); } },
      { label: "링크", title: "링크", run: function () {
        var url = prompt("링크 주소 (https://…)", "https://");
        if (!url) return;
        if (!SAFE_LINK.test(url)) { alert("http://, https://, mailto: 주소만 사용할 수 있습니다."); return; }
        if (selectionText()) exec("createLink", url);
        else insertHtml('<a href="' + escapeHtml(url) + '">' + escapeHtml(url) + "</a>");
      } },
      { label: "• 목록", title: "글머리 목록", run: function () { exec("insertUnorderedList"); } },
      { label: "1. 목록", title: "번호 목록", run: function () { exec("insertOrderedList"); } },
      { label: "❝", title: "인용", run: function () { toggleBlock("blockquote"); } },
      { label: "표", title: "표", run: function () {
        insertHtml("<table><thead><tr><th>제목</th><th>제목</th></tr></thead><tbody><tr><td>내용</td><td>내용</td></tr></tbody></table><p><br></p>");
      } },
      { label: "―", title: "구분선", run: function () { exec("insertHorizontalRule"); } }
    ];
    if (canUpload) {
      actions.splice(8, 0, { label: "🖼 이미지", title: "이미지 업로드", run: function () { pickImage(insertImage); } });
      actions.splice(9, 0, { label: "📎 파일", title: "파일 첨부", run: function () { pickFile(insertAttachment); } });
    }
    if (external) {
      actions.splice(8, 0, { label: "🌐 이미지 주소", title: "외부 이미지 주소 삽입", run: function () {
        var link = promptImageUrl();
        if (link) insertHtml('<img src="' + escapeHtml(link) + '" alt="이미지"><p><br></p>');
      } });
    }
    actions.forEach(function (a) { button(bar, a.label, a.title, a.style, a.run); });
    button(bar, "마크다운 보기", "마크다운 원문으로 전환", "margin-left:auto", function () { setMode(false); });

    function insertAttachment(file) {
      uploadAttachment(area, file).then(function (r) {
        insertHtml('<a href="' + escapeHtml(r.url) + '">' + escapeHtml(r.label) + "</a>&nbsp;");
      }).catch(function (error) { alert("파일 업로드 실패: " + error.message); });
    }

    function insertImage(file) {
      uploadImage(area, file).then(function (url) {
        insertHtml('<img src="' + url + '" alt="' + escapeHtml(imageAlt(file)) + '"><p><br></p>');
      }).catch(function (error) { alert("이미지 업로드 실패: " + error.message); });
    }

    function sync() {
      externalImages = external;
      area.value = domToMd(surface);
      var over = maxLength && area.value.length > maxLength;
      surface.classList.toggle("md-over", !!over);
      surface.title = over ? "최대 " + maxLength + "자를 넘었습니다 (" + area.value.length + "자)" : "";
    }

    // Typing "## ", "- ", "1. " or "> " at the start of a line applies that format.
    function shortcut() {
      var sel = window.getSelection();
      if (!sel.rangeCount || !sel.isCollapsed) return;
      var node = sel.anchorNode;
      while (node && node.parentNode !== surface) node = node.parentNode;
      if (!node || node.nodeType !== 1 || !/^(P|DIV)$/.test(node.tagName)) return;
      var line = node.textContent.replace(/\u00a0/g, " ");
      var heading = /^(#{1,3}) $/.exec(line);
      var command = null, value = null;
      if (heading) { command = "formatBlock"; value = "h" + heading[1].length; }
      else if (/^[-*] $/.test(line)) command = "insertUnorderedList";
      else if (/^1\. $/.test(line)) command = "insertOrderedList";
      else if (line === "> ") { command = "formatBlock"; value = "blockquote"; }
      if (!command) return;
      node.textContent = "";
      el("br", node);
      var range = document.createRange();
      range.setStart(node, 0);
      range.collapse(true);
      sel.removeAllRanges();
      sel.addRange(range);
      document.execCommand(command, false, value);
    }

    surface.addEventListener("input", function (e) {
      if (e.inputType === "insertText" && e.data === " ") shortcut();
      sync();
    });
    surface.addEventListener("keydown", function (e) {
      // Leave a code block with Ctrl+Enter, so Enter keeps adding lines inside it.
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && currentBlockTag() === "PRE") {
        e.preventDefault();
        exec("formatBlock", "p");
      }
    });
    surface.addEventListener("paste", function (e) {
      var data = e.clipboardData;
      if (!data) return;
      var file = canUpload && imageFile(data.files);
      e.preventDefault();
      if (file) insertImage(file);
      else document.execCommand("insertText", false, data.getData("text/plain"));
    });
    surface.addEventListener("drop", function (e) {
      var files = canUpload && e.dataTransfer && e.dataTransfer.files;
      if (!files || !files.length) return;
      e.preventDefault();
      var image = imageFile(files);
      if (image) insertImage(image);
      else insertAttachment(files[0]);
    });
    surface.addEventListener("blur", sync);

    function setMode(visual) {
      externalImages = external;
      if (visual) mdToDom(area.value, surface);
      else sync();
      area.style.display = visual ? "none" : "";
      sourceBar.style.display = visual ? "none" : "";
      bar.style.display = visual ? "" : "none";
      surface.style.display = visual ? "" : "none";
      area.required = visual ? false : required;
      (visual ? surface : area).focus();
    }

    area.parentNode.insertBefore(sourceBar, area);
    area.parentNode.insertBefore(bar, sourceBar);
    area.parentNode.insertBefore(surface, sourceBar);
    document.execCommand("defaultParagraphSeparator", false, "p");

    if (area.form) {
      area.form.addEventListener("submit", function (e) {
        if (surface.style.display !== "none") sync();
        if (required && !area.value.trim()) {
          e.preventDefault();
          alert("내용을 입력해 주세요.");
          surface.style.display === "none" ? area.focus() : surface.focus();
        }
      });
    }

    if (canUpload) {
      area.addEventListener("paste", function (e) {
        var file = e.clipboardData && imageFile(e.clipboardData.files);
        if (!file) return;
        e.preventDefault();
        var placeholder = "![업로드 중...]()";
        area.setRangeText(placeholder, area.selectionStart, area.selectionEnd, "end");
        uploadImage(area, file).then(function (url) {
          area.value = area.value.replace(placeholder, "![" + imageAlt(file) + "](" + url + ")");
        }).catch(function (error) {
          area.value = area.value.replace(placeholder, "");
          alert("이미지 업로드 실패: " + error.message);
        });
      });
    }

    void toWysiwyg;
    setMode(true);
  }

  function init() {
    document.querySelectorAll(".board-form textarea").forEach(mount);
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init);
  else init();
})();
