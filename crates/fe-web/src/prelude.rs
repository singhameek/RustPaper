//! JavaScript runtime shim for the built-in web engine.
//!
//! The shim provides the browser globals that wallpaper pages use (DOM,
//! Canvas 2D, timers, animation frames, events, images) on top of a small
//! JSON bridge into Rust (`__rp_op`). It is evaluated once per page before
//! the compatibility bridge and the page scripts.
//!
//! Rust calls back into the shim with:
//! - `__rpInit(json)`: install the parsed document tree and viewport.
//! - `__rpFrame(nowMs)`: run due timers and animation-frame callbacks.
//! - `__rpHostEvent(name, json)`: deliver host events (load, resize, audio,
//!   user properties, input).

pub const PRELUDE_JS: &str = r##"var __rpBoot = (function () {
  var G = globalThis;
  var state = { now: 0, width: 1280, height: 720, startedAt: 0 };
  var byId = {};
  var canvases = {};
  var mediaEls = {};
  var doc = null, htmlEl = null, headEl = null, bodyEl = null;
  var timers = {};
  var nextTimerId = 1;
  var rafQueue = [];
  var nextRafId = 1;
  var warned = {};
  var lastHover = null;

  function rp(req) {
    var out = __rp_op(JSON.stringify(req));
    if (out === null || out === undefined) return null;
    if (typeof out !== 'string') return out;
    try { return JSON.parse(out); } catch (e) { return null; }
  }
  function logLine(level, msg) {
    try { rp({ op: 'log', level: level, msg: String(msg).slice(0, 2000) }); } catch (e) {}
  }
  function warnOnce(key, msg) {
    if (warned[key]) return;
    warned[key] = true;
    logLine('warn', msg);
  }
  function errText(e) {
    if (!e) return 'error';
    if (e.stack) return String(e.stack);
    if (e.message) return String(e.message);
    return String(e);
  }
  function defProp(obj, name, get, set) {
    var desc = { get: get, enumerable: true, configurable: true };
    if (set) desc.set = set;
    Object.defineProperty(obj, name, desc);
  }
  function defValue(obj, name, value) {
    Object.defineProperty(obj, name, { get: function () { return value; }, set: function (v) { value = v; }, enumerable: true, configurable: true });
  }

  // ------------------------------------------------------------------
  // Events
  // ------------------------------------------------------------------
  function RPEvent(type, init) {
    init = init || {};
    this.type = String(type);
    this.bubbles = !!init.bubbles;
    this.cancelable = !!init.cancelable;
    this.defaultPrevented = false;
    this.target = null;
    this.currentTarget = null;
    this.srcElement = null;
    this.timeStamp = state.now;
    this.detail = init.detail !== undefined ? init.detail : null;
    var __cx = init.clientX !== undefined ? init.clientX : (init.x !== undefined ? init.x : 0);
    var __cy = init.clientY !== undefined ? init.clientY : (init.y !== undefined ? init.y : 0);
    this.clientX = +__cx || 0; this.clientY = +__cy || 0;
    this.pageX = init.pageX !== undefined ? +init.pageX : this.clientX;
    this.pageY = init.pageY !== undefined ? +init.pageY : this.clientY;
    this.screenX = this.clientX; this.screenY = this.clientY;
    this.offsetX = this.clientX; this.offsetY = this.clientY;
    this.x = this.clientX; this.y = this.clientY;
    this.movementX = +(init.movementX || 0); this.movementY = +(init.movementY || 0);
    this.button = +(init.button || 0); this.buttons = +(init.buttons || 0);
    this.which = +(init.which || init.button || 0);
    this.deltaX = +(init.deltaX || 0); this.deltaY = +(init.deltaY || 0); this.deltaZ = 0; this.deltaMode = 0;
    this.key = init.key || ''; this.code = init.code || ''; this.keyCode = +(init.keyCode || 0);
    this.ctrlKey = !!init.ctrlKey; this.shiftKey = !!init.shiftKey; this.altKey = !!init.altKey; this.metaKey = !!init.metaKey;
    this.touches = init.touches || []; this.changedTouches = init.changedTouches || []; this.targetTouches = this.touches;
    this.pointerId = +(init.pointerId || 1); this.pointerType = init.pointerType || 'mouse'; this.isPrimary = true;
    this.pressure = +(init.pressure || 0); this.width = +(init.width || 0); this.height = +(init.height || 0);
    this.relatedTarget = null; this.returnValue = true;
    this.__stopped = false; this.__immediate = false;
    this.__rpEvent = true;
  }
  RPEvent.prototype.preventDefault = function () { this.defaultPrevented = true; this.returnValue = false; };
  RPEvent.prototype.stopPropagation = function () { this.__stopped = true; };
  RPEvent.prototype.stopImmediatePropagation = function () { this.__stopped = true; this.__immediate = true; };
  RPEvent.prototype.composedPath = function () { return this.__path ? this.__path.slice() : []; };
  RPEvent.prototype.initEvent = function (type, bubbles, cancelable) {
    this.type = String(type); this.bubbles = !!bubbles; this.cancelable = !!cancelable;
  };
  function CustomEvent(type, init) {
    RPEvent.call(this, type, init || {});
    if (init && init.detail !== undefined) this.detail = init.detail;
  }
  CustomEvent.prototype = Object.create(RPEvent.prototype);
  CustomEvent.prototype.constructor = CustomEvent;
  function makeEventCtor() {
    function RPSubEvent(type, init) { RPEvent.call(this, type, init || {}); }
    RPSubEvent.prototype = Object.create(RPEvent.prototype);
    RPSubEvent.prototype.constructor = RPSubEvent;
    return RPSubEvent;
  }
  G.Event = RPEvent;
  G.UIEvent = RPEvent;
  G.CustomEvent = CustomEvent;
  G.MouseEvent = makeEventCtor();
  G.PointerEvent = makeEventCtor();
  G.KeyboardEvent = makeEventCtor();
  G.WheelEvent = makeEventCtor();
  G.TouchEvent = makeEventCtor();
  G.FocusEvent = makeEventCtor();
  G.InputEvent = makeEventCtor();
  G.ErrorEvent = makeEventCtor();
  G.ProgressEvent = makeEventCtor();
  G.MessageEvent = makeEventCtor();
  G.AnimationEvent = makeEventCtor();
  G.TransitionEvent = makeEventCtor();

  function addListener(target, type, fn, options) {
    if (!fn) return;
    if (typeof fn !== 'function' && typeof fn.handleEvent !== 'function') return;
    type = String(type);
    var capture = !!(options === true || (options && typeof options === 'object' && options.capture));
    var once = !!(options && typeof options === 'object' && options.once);
    var arr = target.__listeners[type] || (target.__listeners[type] = []);
    for (var i = 0; i < arr.length; i++) { if (arr[i].fn === fn && arr[i].capture === capture) return; }
    arr.push({ fn: fn, once: once, capture: capture });
  }
  function removeListener(target, type, fn, options) {
    var arr = target.__listeners[String(type)];
    if (!arr) return;
    var capture = !!(options === true || (options && typeof options === 'object' && options.capture));
    for (var i = 0; i < arr.length; i++) {
      if (arr[i].fn === fn && arr[i].capture === capture) { arr.splice(i, 1); return; }
    }
    // Be forgiving when a page forgets the capture flag on removal.
    for (var j = 0; j < arr.length; j++) {
      if (arr[j].fn === fn) { arr.splice(j, 1); return; }
    }
  }
  function callListener(node, l, evt) {
    try {
      if (typeof l.fn === 'function') l.fn.call(node, evt);
      else l.fn.handleEvent(evt);
    } catch (e) { logLine('error', 'event "' + evt.type + '": ' + errText(e)); }
  }
  function invokeListeners(node, evt, capturePhase) {
    var arr = node.__listeners && node.__listeners[evt.type];
    if (arr && arr.length) {
      var copy = arr.slice();
      for (var i = 0; i < copy.length; i++) {
        if (evt.__immediate) return true;
        var l = copy[i];
        if (capturePhase !== null && !!l.capture !== capturePhase) continue;
        if (l.once) removeListener(node, evt.type, l.fn, l.capture);
        callListener(node, l, evt);
      }
    }
    return !!evt.__immediate;
  }
  function invokeOnProp(node, evt) {
    if (evt.__immediate) return;
    var h = null;
    try { h = node['on' + evt.type]; } catch (e1) { h = null; }
    if (typeof h === 'function') {
      try { if (h.call(node, evt) === false) evt.preventDefault(); } catch (e2) { logLine('error', 'on' + evt.type + ': ' + errText(e2)); }
    }
  }
  // Runs listeners of a single node without propagation (used by XHR).
  function invokeOn(node, evt) {
    if (!evt.target) { evt.target = node; evt.currentTarget = node; }
    if (invokeListeners(node, evt, null)) return;
    invokeOnProp(node, evt);
  }
  function dispatchEventFull(target, evt) {
    if (!evt) return true;
    if (!evt.__rpEvent) {
      if (evt.type === undefined) return true;
      var init = {};
      for (var k in evt) { if (Object.prototype.hasOwnProperty.call(evt, k)) init[k] = evt[k]; }
      var plainType = evt.type;
      evt = new RPEvent(plainType, init);
    }
    var path = [target];
    if (target === G) {
      // window only
    } else if (target === doc) {
      if (evt.bubbles) path.push(G);
    } else {
      var p = target.__parent;
      while (p) { path.push(p); p = p.__parent; }
      if (evt.bubbles) { path.push(doc); path.push(G); }
    }
    evt.target = target; evt.srcElement = target; evt.__path = path;
    evt.currentTarget = target;
    // Capture phase: outermost ancestor first, down to the target's parent.
    for (var c = path.length - 1; c >= 1; c--) {
      if (evt.__stopped) break;
      evt.currentTarget = path[c];
      invokeListeners(path[c], evt, true);
    }
    // Target phase: every listener on the target in registration order, then onX.
    if (!evt.__stopped) {
      evt.currentTarget = target;
      invokeListeners(target, evt, null);
      if (!evt.__immediate) invokeOnProp(target, evt);
    }
    // Bubble phase: ancestors from the target's parent up to window.
    if (evt.bubbles) {
      for (var b = 1; b < path.length; b++) {
        if (evt.__stopped) break;
        evt.currentTarget = path[b];
        invokeListeners(path[b], evt, false);
        if (!evt.__immediate) invokeOnProp(path[b], evt);
      }
    }
    evt.currentTarget = target;
    evt.__stopped = false; evt.__immediate = false;
    return !evt.defaultPrevented;
  }

  // ------------------------------------------------------------------
  // DOM wrappers
  // ------------------------------------------------------------------
  function syncChildren(el) {
    var kids = el.__children;
    var els = [];
    for (var i = 0; i < kids.length; i++) {
      var k = kids[i];
      k.__parent = el;
      k.parentNode = el;
      k.parentElement = el.nodeType === 1 ? el : null;
      if (k.nodeType === 1) els.push(k);
      k.previousSibling = i > 0 ? kids[i - 1] : null;
      k.nextSibling = i < kids.length - 1 ? kids[i + 1] : null;
      if (k.nodeType !== 1) { k.previousElementSibling = null; k.nextElementSibling = null; }
    }
    for (var a = 0; a < els.length; a++) {
      els[a].previousElementSibling = a > 0 ? els[a - 1] : null;
      els[a].nextElementSibling = a < els.length - 1 ? els[a + 1] : null;
    }
    el.childNodes = kids;
    el.children = els;
    el.firstChild = kids[0] || null;
    el.lastChild = kids[kids.length - 1] || null;
    el.firstElementChild = els[0] || null;
    el.lastElementChild = els[els.length - 1] || null;
  }

  function RPElement(id, tag, attrs) {
    this.__id = id;
    this.__listeners = {};
    this.__parent = null;
    this.__children = [];
    this.__attrs = {};
    this.__style = null;
    this.__classList = null;
    this.__dataset = null;
    this.__canvasId = 0;
    this.__ctx = null;
    this.__imgId = 0;
    this.nodeType = 1;
    this.__tag = String(tag).toLowerCase();
    this.tagName = this.__tag.toUpperCase();
    this.nodeName = this.tagName;
    this.localName = this.__tag;
    this.namespaceURI = 'http://www.w3.org/1999/xhtml';
    this.ownerDocument = null;
    this.parentNode = null;
    this.parentElement = null;
    this.previousSibling = null; this.nextSibling = null;
    this.previousElementSibling = null; this.nextElementSibling = null;
    this.childNodes = [];
    this.children = [];
    this.firstChild = null; this.lastChild = null;
    this.firstElementChild = null; this.lastElementChild = null;
    this.naturalWidth = 0; this.naturalHeight = 0; this.complete = false;
    this.scrollTop = 0; this.scrollLeft = 0;
    this.tabIndex = -1;
    if (attrs) {
      for (var k in attrs) {
        if (Object.prototype.hasOwnProperty.call(attrs, k)) this.__attrs[String(k).toLowerCase()] = String(attrs[k]);
      }
    }
    if (this.__tag === 'canvas') {
      this.__warnedCtx = false;
    }
  }

  var elProto = RPElement.prototype;

  elProto.__syncChildren = function () { syncChildren(this); };

  function detachWrapper(child) {
    child.__parent = null;
    child.parentNode = null;
    child.parentElement = null;
  }

  elProto.appendChild = function (child) {
    if (!child) return child;
    if (child === this || (child.contains && child.contains(this))) {
      warnOnce('append-cycle', 'appendChild: cannot insert a node into itself or its descendant');
      return child;
    }
    if (child.nodeType === 11) { // fragment
      var fkids = child.__children.slice();
      for (var fi = 0; fi < fkids.length; fi++) this.appendChild(fkids[fi]);
      child.__children = [];
      syncChildren(child);
      return child;
    }
    if (child.__parent) child.__parent.removeChild(child);
    else detachWrapper(child);
    this.__children.push(child);
    syncChildren(this);
    rp({ op: 'append', p: this.__id, c: child.__id });
    return child;
  };
  elProto.insertBefore = function (child, ref) {
    if (!child) return child;
    if (child === ref) return child;
    if (child === this || (child.contains && child.contains(this))) {
      warnOnce('insert-cycle', 'insertBefore: cannot insert a node into itself or its descendant');
      return child;
    }
    if (child.nodeType === 11) {
      var fkids = child.__children.slice();
      for (var fj = 0; fj < fkids.length; fj++) this.insertBefore(fkids[fj], ref);
      child.__children = [];
      syncChildren(child);
      return child;
    }
    if (child.__parent) child.__parent.removeChild(child);
    else detachWrapper(child);
    var idx = ref ? this.__children.indexOf(ref) : -1;
    if (idx < 0) {
      this.__children.push(child);
      syncChildren(this);
      rp({ op: 'append', p: this.__id, c: child.__id });
    } else {
      this.__children.splice(idx, 0, child);
      syncChildren(this);
      rp({ op: 'insertBefore', p: this.__id, c: child.__id, ref: ref.__id });
    }
    return child;
  };
  elProto.removeChild = function (child) {
    if (!child) return child;
    var idx = this.__children.indexOf(child);
    if (idx >= 0) {
      this.__children.splice(idx, 1);
      syncChildren(this);
      detachWrapper(child);
      child.previousSibling = null; child.nextSibling = null;
      rp({ op: 'removeChild', p: this.__id, c: child.__id });
    }
    return child;
  };
  elProto.replaceChild = function (newChild, oldChild) {
    if (newChild === oldChild) return oldChild;
    this.insertBefore(newChild, oldChild);
    this.removeChild(oldChild);
    return oldChild;
  };
  elProto.remove = function () {
    if (this.__parent) this.__parent.removeChild(this);
    else rp({ op: 'remove', id: this.__id });
  };
  elProto.contains = function (node) {
    var cur = node;
    while (cur) { if (cur === this) return true; cur = cur.__parent; }
    return false;
  };
  elProto.hasChildNodes = function () { return this.__children.length > 0; };
  elProto.cloneNode = function (deep) {
    var copy = doc.createElement(this.__tag);
    for (var k in this.__attrs) { if (Object.prototype.hasOwnProperty.call(this.__attrs, k)) copy.setAttribute(k, this.__attrs[k]); }
    if (deep) {
      for (var i = 0; i < this.__children.length; i++) {
        var c = this.__children[i];
        if (c.nodeType === 3) copy.appendChild(doc.createTextNode(c.data));
        else if (c.nodeType === 1) copy.appendChild(c.cloneNode(true));
      }
    }
    return copy;
  };
  elProto.normalize = function () {};

  // ---- attributes ----
  elProto.getAttribute = function (name) {
    var v = this.__attrs[String(name).toLowerCase()];
    return v === undefined ? null : v;
  };
  elProto.hasAttribute = function (name) { return Object.prototype.hasOwnProperty.call(this.__attrs, String(name).toLowerCase()); };
  elProto.getAttributeNS = function (ns, name) { return this.getAttribute(name); };
  elProto.removeAttributeNamespace = function (ns, name) { this.removeAttribute(name); };

  elProto.__onAttrChanged = function (name, value) {
    if (name === 'style') { /* cached style object updates itself */ }
    if (this.__tag === 'canvas' && (name === 'width' || name === 'height') && this.__canvasId) {
      rp({ op: 'cvresize', id: this.__canvasId, w: this.width, h: this.height });
      if (this.__ctx && this.__ctx.__resetState) this.__ctx.__resetState();
    }
    if (this.__tag === 'img' && name === 'src') {
      this.__loadSrc(value);
    }
    if (this.__tag === 'img' && (name === 'width' || name === 'height') && this.__imgW) {
      // layout reads attributes directly
    }
    if (this.__tag === 'video' || this.__tag === 'audio') {
      if (name === 'src' || name === 'poster') {
        this.__mediaReload();
      } else if (name === 'muted') {
        ensureMedia(this).muted = this.hasAttribute('muted');
        this.__mediaAudio('volume');
      } else if (name === 'loop') {
        ensureMedia(this).loop = this.hasAttribute('loop');
      } else if (name === 'autoplay') {
        ensureMedia(this).autoplay = this.hasAttribute('autoplay');
        if (this.hasAttribute('autoplay') && ensureMedia(this).loaded) this.play();
      }
    }
  };
  elProto.__loadSrc = function (src) {
    var res = rp({ op: 'image', src: String(src) });
    if (res) {
      this.__imgId = res.i;
      this.naturalWidth = res.w;
      this.naturalHeight = res.h;
      this.complete = true;
      var el = this;
      G.setTimeout(function () { el.dispatchEvent(new RPEvent('load', {})); }, 0);
    } else {
      this.__imgId = 0;
      this.naturalWidth = 0;
      this.naturalHeight = 0;
      this.complete = true;
      var el2 = this;
      G.setTimeout(function () { el2.dispatchEvent(new RPEvent('error', {})); }, 0);
    }
  };
  elProto.setAttribute = function (name, value) {
    name = String(name).toLowerCase();
    value = String(value);
    this.__attrs[name] = value;
    if (name === 'style') {
      if (this.__style) this.__style = null;
    }
    if (name === 'class') this.__classList = null;
    rp({ op: 'attr', id: this.__id, name: name, value: value });
    this.__onAttrChanged(name, value);
  };
  elProto.removeAttribute = function (name) {
    name = String(name).toLowerCase();
    delete this.__attrs[name];
    if (name === 'style') this.__style = null;
    if (name === 'class') this.__classList = null;
    if (name === 'open' && this.nodeType === 1 && this.__tag === 'dialog') this.__open = false;
    rp({ op: 'removeAttr', id: this.__id, name: name });
  };
  elProto.toggleAttribute = function (name, force) {
    var has = this.hasAttribute(name);
    var want = force === undefined ? !has : !!force;
    if (want) this.setAttribute(name, '');
    else this.removeAttribute(name);
    return want;
  };

  // ---- style ----
  var STYLE_PROPS = ['alignContent', 'alignItems', 'alignSelf', 'animation', 'animationDelay', 'animationDirection', 'animationDuration', 'animationFillMode', 'animationIterationCount', 'animationName', 'animationPlayState', 'animationTimingFunction', 'aspectRatio', 'backdropFilter', 'backfaceVisibility', 'background', 'backgroundAttachment', 'backgroundClip', 'backgroundColor', 'backgroundImage', 'backgroundPosition', 'backgroundPositionX', 'backgroundPositionY', 'backgroundRepeat', 'backgroundSize', 'border', 'borderBottom', 'borderBottomColor', 'borderBottomLeftRadius', 'borderBottomRightRadius', 'borderBottomStyle', 'borderBottomWidth', 'borderCollapse', 'borderColor', 'borderImage', 'borderLeft', 'borderLeftColor', 'borderLeftStyle', 'borderLeftWidth', 'borderRadius', 'borderRight', 'borderRightColor', 'borderRightStyle', 'borderRightWidth', 'borderSpacing', 'borderStyle', 'borderTop', 'borderTopColor', 'borderTopLeftRadius', 'borderTopRightRadius', 'borderTopStyle', 'borderTopWidth', 'borderWidth', 'bottom', 'boxShadow', 'boxSizing', 'caretColor', 'clear', 'clip', 'clipPath', 'color', 'columnGap', 'content', 'cursor', 'direction', 'display', 'filter', 'flex', 'flexBasis', 'flexDirection', 'flexFlow', 'flexGrow', 'flexShrink', 'flexWrap', 'float', 'font', 'fontFamily', 'fontFeatureSettings', 'fontSize', 'fontStretch', 'fontStyle', 'fontVariant', 'fontWeight', 'gap', 'gridArea', 'gridAutoColumns', 'gridAutoFlow', 'gridAutoRows', 'gridColumn', 'gridColumnEnd', 'gridColumnStart', 'gridGap', 'gridRow', 'gridRowEnd', 'gridRowStart', 'gridTemplateAreas', 'gridTemplateColumns', 'gridTemplateRows', 'height', 'imageRendering', 'inset', 'justifyContent', 'justifyItems', 'justifySelf', 'left', 'letterSpacing', 'lineHeight', 'listStyle', 'listStyleType', 'margin', 'marginBottom', 'marginLeft', 'marginRight', 'marginTop', 'mask', 'maxHeight', 'maxWidth', 'minHeight', 'minWidth', 'mixBlendMode', 'objectFit', 'objectPosition', 'opacity', 'order', 'outline', 'overflow', 'overflowX', 'overflowY', 'padding', 'paddingBottom', 'paddingLeft', 'paddingRight', 'paddingTop', 'perspective', 'perspectiveOrigin', 'placeItems', 'pointerEvents', 'position', 'resize', 'right', 'rowGap', 'scrollBehavior', 'textAlign', 'textDecoration', 'textIndent', 'textOverflow', 'textShadow', 'textTransform', 'top', 'touchAction', 'transform', 'transformOrigin', 'transformStyle', 'transition', 'transitionDelay', 'transitionDuration', 'transitionProperty', 'transitionTimingFunction', 'unicodeBidi', 'userSelect', 'verticalAlign', 'visibility', 'whiteSpace', 'width', 'willChange', 'wordBreak', 'wordSpacing', 'wordWrap', 'zIndex', 'zoom'];
  var STYLE_KEBAB = {};
  for (var si = 0; si < STYLE_PROPS.length; si++) {
    STYLE_KEBAB[STYLE_PROPS[si]] = STYLE_PROPS[si].replace(/[A-Z]/g, function (m) { return '-' + m.toLowerCase(); });
  }
  function parseStyleText(text) {
    var map = {};
    var parts = String(text || '').split(';');
    for (var i = 0; i < parts.length; i++) {
      var part = parts[i];
      var idx = part.indexOf(':');
      if (idx > 0) {
        var k = part.slice(0, idx).trim().toLowerCase();
        var v = part.slice(idx + 1).trim();
        if (k && v) map[k] = v;
      }
    }
    return map;
  }
  elProto.__getStyle = function () {
    if (this.__style) return this.__style;
    var el = this;
    var map = parseStyleText(el.__attrs.style || '');
    function applyAttr() {
      var parts = [];
      for (var k in map) { if (Object.prototype.hasOwnProperty.call(map, k)) parts.push(k + ': ' + map[k]); }
      var s = parts.join('; ');
      el.__attrs.style = s;
      rp({ op: 'attr', id: el.__id, name: 'style', value: s });
    }
    var style = {};
    function bind(camel) {
      var kebab = STYLE_KEBAB[camel];
      Object.defineProperty(style, camel, {
        get: function () { return map[kebab] || ''; },
        set: function (v) {
          if (v === null || v === undefined || v === '') delete map[kebab];
          else map[kebab] = String(v);
          applyAttr();
        },
        enumerable: true, configurable: true
      });
    }
    for (var i = 0; i < STYLE_PROPS.length; i++) bind(STYLE_PROPS[i]);
    Object.defineProperty(style, 'cssText', {
      get: function () { return el.__attrs.style || ''; },
      set: function (v) { map = parseStyleText(v); applyAttr(); },
      enumerable: true, configurable: true
    });
    style.setProperty = function (name, value) {
      name = String(name).toLowerCase();
      if (value === null || value === undefined || value === '') delete map[name];
      else map[name] = String(value);
      applyAttr();
    };
    style.removeProperty = function (name) {
      name = String(name).toLowerCase();
      var old = map[name] || '';
      delete map[name];
      applyAttr();
      return old;
    };
    style.getPropertyValue = function (name) { return map[String(name).toLowerCase()] || ''; };
    style.getPropertyPriority = function () { return ''; };
    if (typeof Proxy !== 'undefined') {
      // Allow any CSS property (including ones missing from STYLE_PROPS and
      // custom properties) through camelCase or kebab-case access.
      var kebabOf = function (p) { return String(p).replace(/[A-Z]/g, function (m) { return '-' + m.toLowerCase(); }); };
      style = new Proxy(style, {
        get: function (t, p) {
          if (typeof p === 'symbol' || p in t) return t[p];
          return map[kebabOf(p)] || '';
        },
        set: function (t, p, v) {
          if (typeof p === 'symbol' || p in t) { t[p] = v; return true; }
          var key = kebabOf(p);
          if (v === null || v === undefined || v === '') delete map[key];
          else map[key] = String(v);
          applyAttr();
          return true;
        }
      });
    }
    el.__style = style;
    return style;
  };

  elProto.__getClassList = function () {
    if (this.__classList) return this.__classList;
    var el = this;
    function list() {
      var c = (el.__attrs['class'] || '').trim();
      return c ? c.split(/\s+/) : [];
    }
    function save(arr) { el.setAttribute('class', arr.join(' ')); }
    var cl = {
      add: function () {
        var a = list();
        for (var i = 0; i < arguments.length; i++) { var t = String(arguments[i]); if (t && a.indexOf(t) < 0) a.push(t); }
        save(a);
      },
      remove: function () {
        var a = list();
        for (var i = 0; i < arguments.length; i++) {
          var t = String(arguments[i]);
          a = a.filter(function (x) { return x !== t; });
        }
        save(a);
      },
      contains: function (t) { return list().indexOf(String(t)) >= 0; },
      toggle: function (t, force) {
        var has = cl.contains(t);
        var want = force === undefined ? !has : !!force;
        if (want && !has) { cl.add(t); return true; }
        if (!want && has) { cl.remove(t); return false; }
        return want;
      },
      replace: function (o, n) {
        var a = list();
        var i = a.indexOf(String(o));
        if (i >= 0) { a[i] = String(n); save(a); return true; }
        return false;
      },
      item: function (i) { return list()[i] || null; },
      forEach: function (fn, thisArg) { list().forEach(fn, thisArg); },
      toString: function () { return el.__attrs['class'] || ''; }
    };
    Object.defineProperty(cl, 'length', { get: function () { return list().length; } });
    if (typeof Symbol !== 'undefined' && Symbol.iterator) {
      cl[Symbol.iterator] = function () { return list()[Symbol.iterator](); };
    }
    cl.supports = function () { return false; };
    Object.defineProperty(cl, 'value', {
      get: function () { return el.__attrs['class'] || ''; },
      set: function (v) { save(String(v).trim().split(/\s+/).filter(Boolean)); }
    });
    el.__classList = cl;
    return cl;
  };

  elProto.__getDataset = function () {
    if (this.__dataset) return this.__dataset;
    var el = this;
    var ds = {};
    var keys = Object.keys(el.__attrs);
    for (var i = 0; i < keys.length; i++) {
      var k = keys[i];
      if (k.indexOf('data-') === 0) {
        var camel = k.slice(5).replace(/-([a-z])/g, function (m, c) { return c.toUpperCase(); });
        (function (attr, camelName) {
          Object.defineProperty(ds, camelName, {
            get: function () { return el.__attrs[attr]; },
            set: function (v) { el.setAttribute(attr, v); },
            enumerable: true, configurable: true
          });
        })(k, camel);
      }
    }
    el.__dataset = ds;
    return ds;
  };

  // ---- text / html ----
  function textOf(node) {
    if (!node) return '';
    if (node.nodeType === 3) return node.data;
    if (node.nodeType === 8) return '';
    var out = '';
    var kids = node.__children || [];
    for (var i = 0; i < kids.length; i++) {
      var k = kids[i];
      if (k.nodeType === 1 && (k.__tag === 'script' || k.__tag === 'style')) continue;
      out += textOf(k);
    }
    return out;
  }
  function escAttr(s) {
    return String(s).replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');
  }
  function escText(s) {
    return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  }
  var VOID_TAGS = { area: 1, base: 1, br: 1, col: 1, embed: 1, hr: 1, img: 1, input: 1, link: 1, meta: 1, param: 1, source: 1, track: 1, wbr: 1 };
  function serializeNode(n) {
    if (n.nodeType === 3) return escText(n.data);
    if (n.nodeType === 8) return '<!--' + n.data + '-->';
    if (n.nodeType !== 1) {
      var out0 = '';
      for (var j0 = 0; j0 < (n.__children || []).length; j0++) out0 += serializeNode(n.__children[j0]);
      return out0;
    }
    var s = '<' + n.__tag;
    for (var k in n.__attrs) {
      if (Object.prototype.hasOwnProperty.call(n.__attrs, k)) s += ' ' + k + '="' + escAttr(n.__attrs[k]) + '"';
    }
    s += '>';
    if (VOID_TAGS[n.__tag]) return s;
    if (n.__tag === 'canvas') return s + '</canvas>';
    for (var i = 0; i < n.__children.length; i++) s += serializeNode(n.__children[i]);
    return s + '</' + n.__tag + '>';
  }
  function setTextOf(el, v) {
    v = v === null || v === undefined ? '' : String(v);
    var newId = rp({ op: 'text', id: el.__id, text: v });
    if (newId === -1) { warnOnce('dom-limit', 'DOM node limit reached; text update ignored'); return; }
    for (var i = 0; i < el.__children.length; i++) detachWrapper(el.__children[i]);
    el.__children = [];
    if (newId) {
      var t = new RPText(newId, v);
      t.ownerDocument = doc;
      byId[newId] = t;
      t.__parent = el;
      el.__children.push(t);
    }
    syncChildren(el);
  }
  function setHTMLOf(el, v) {
    v = v === null || v === undefined ? '' : String(v);
    var trees = rp({ op: 'innerHTML', id: el.__id, html: v });
    if (trees === null) { warnOnce('dom-limit', 'DOM node limit reached; innerHTML update ignored'); return; }
    if (!trees || !trees.length) trees = [];
    for (var i = 0; i < el.__children.length; i++) detachWrapper(el.__children[i]);
    var kids = [];
    for (var j = 0; j < trees.length; j++) {
      var node = buildTree(trees[j]);
      if (node) { node.__parent = el; kids.push(node); }
    }
    el.__children = kids;
    syncChildren(el);
    var imgs = el.querySelectorAll('img');
    for (var m = 0; m < imgs.length; m++) {
      if (imgs[m].__attrs.src) imgs[m].__loadSrc(imgs[m].__attrs.src);
    }
  }

  // ---- selectors / queries ----
  function escapeSelIdent(s) { return String(s).replace(/([^a-zA-Z0-9_-])/g, '\\$1'); }
  elProto.querySelector = function (sel) {
    var r = rp({ op: 'query', sel: String(sel), root: this.__id });
    if (r && r.length) return byId[r[0]] || null;
    return null;
  };
  elProto.querySelectorAll = function (sel) {
    var r = rp({ op: 'query', sel: String(sel), root: this.__id }) || [];
    var arr = [];
    for (var i = 0; i < r.length; i++) { var w = byId[r[i]]; if (w) arr.push(w); }
    return makeNodeList(arr);
  };
  elProto.getElementsByTagName = function (tag) {
    tag = String(tag);
    var sel = tag === '*' ? '*' : tag.toLowerCase();
    return this.querySelectorAll(sel);
  };
  elProto.getElementsByClassName = function (cls) {
    var parts = String(cls).trim().split(/\s+/).filter(Boolean);
    if (!parts.length) return makeNodeList([]);
    var sel = parts.map(function (c) { return '.' + escapeSelIdent(c); }).join('');
    return this.querySelectorAll(sel);
  };
  function makeNodeList(arr) {
    arr.item = function (i) { return this[i] || null; };
    return arr;
  }
  function makeRect(r) {
    var x = r ? +r[0] : 0, y = r ? +r[1] : 0, w = r ? +r[2] : 0, h = r ? +r[3] : 0;
    return {
      x: x, y: y, left: x, top: y, width: w, height: h, right: x + w, bottom: y + h,
      toJSON: function () { return { x: x, y: y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h }; }
    };
  }
  elProto.getBoundingClientRect = function () { return makeRect(rp({ op: 'rect', id: this.__id })); };
  elProto.getClientRects = function () { return [this.getBoundingClientRect()]; };
  // Layout boxes are read lazily from the engine's layout cache, so
  // offsetWidth/scrollHeight and friends are always up to date.
  elProto.__refreshBox = function () {};
  function boxGetter(field, round) {
    return function () {
      var r = this.getBoundingClientRect();
      var v = r[field];
      return round ? Math.round(v) : v;
    };
  }
  defProp(elProto, 'offsetWidth', boxGetter('width', true));
  defProp(elProto, 'offsetHeight', boxGetter('height', true));
  defProp(elProto, 'clientWidth', boxGetter('width', true));
  defProp(elProto, 'clientHeight', boxGetter('height', true));
  defProp(elProto, 'scrollWidth', boxGetter('width', true));
  defProp(elProto, 'scrollHeight', boxGetter('height', true));
  defProp(elProto, 'offsetLeft', boxGetter('left', true));
  defProp(elProto, 'offsetTop', boxGetter('top', true));
  defProp(elProto, 'clientLeft', function () { return 0; });
  defProp(elProto, 'clientTop', function () { return 0; });
  Object.defineProperty(elProto, 'offsetParent', {
    get: function () { return this.parentElement; }, enumerable: true, configurable: true
  });

  // ---- events on elements ----
  elProto.addEventListener = function (type, fn, options) { addListener(this, type, fn, options); };
  elProto.removeEventListener = function (type, fn, options) { removeListener(this, type, fn, options); };
  elProto.dispatchEvent = function (evt) { return dispatchEventFull(this, evt); };
  elProto.click = function () { return dispatchEventFull(this, new RPEvent('click', { bubbles: true, cancelable: true, clientX: 0, clientY: 0, button: 0 })); };
  elProto.focus = function () {
    if (doc.activeElement === this) return;
    var prev = doc.activeElement;
    if (prev && prev !== bodyEl && prev !== doc) {
      dispatchEventFull(prev, new RPEvent('blur', { bubbles: false }));
      dispatchEventFull(prev, new RPEvent('focusout', { bubbles: true }));
    }
    doc.activeElement = this;
    dispatchEventFull(this, new RPEvent('focus', { bubbles: false }));
    dispatchEventFull(this, new RPEvent('focusin', { bubbles: true }));
  };
  elProto.blur = function () {
    if (doc.activeElement !== this) return;
    doc.activeElement = bodyEl || doc;
    dispatchEventFull(this, new RPEvent('blur', { bubbles: false }));
    dispatchEventFull(this, new RPEvent('focusout', { bubbles: true }));
  };
  elProto.scrollIntoView = function () {};
  elProto.scrollTo = function () {};
  elProto.scrollBy = function () {};
  elProto.setPointerCapture = function () {};
  elProto.releasePointerCapture = function () {};
  elProto.hasPointerCapture = function () { return false; };
  elProto.animate = function () {
    var anim = { finished: Promise.resolve(), cancel: function () {}, finish: function () {}, pause: function () {}, play: function () {}, onfinish: null, addEventListener: function () {}, removeEventListener: function () {} };
    return anim;
  };
  elProto.requestFullscreen = function () { return Promise.resolve(); };
  elProto.requestPointerLock = function () {};
  elProto.insertAdjacentHTML = function (pos, html) {
    pos = String(pos).toLowerCase();
    var temp = doc.__scratch;
    setHTMLOf(temp, html);
    var nodes = temp.__children.slice();
    temp.__children = [];
    syncChildren(temp);
    if (pos === 'beforeend') { for (var i = 0; i < nodes.length; i++) this.appendChild(nodes[i]); }
    else if (pos === 'afterbegin') { var ref = this.__children[0] || null; for (var j = 0; j < nodes.length; j++) this.insertBefore(nodes[j], ref); }
    else if (pos === 'beforebegin' && this.__parent) { for (var k = 0; k < nodes.length; k++) this.__parent.insertBefore(nodes[k], this); }
    else if (pos === 'afterend' && this.__parent) { var ref2 = this.nextSibling; for (var m = 0; m < nodes.length; m++) this.__parent.insertBefore(nodes[m], ref2); }
  };
  elProto.insertAdjacentElement = function (pos, el) {
    if (!el) return null;
    pos = String(pos).toLowerCase();
    if (pos === 'beforeend') this.appendChild(el);
    else if (pos === 'afterbegin') this.insertBefore(el, this.__children[0] || null);
    else if (pos === 'beforebegin' && this.__parent) this.__parent.insertBefore(el, this);
    else if (pos === 'afterend' && this.__parent) this.__parent.insertBefore(el, this.nextSibling);
    return el;
  };
  elProto.insertAdjacentText = function (pos, text) {
    var t = doc.createTextNode(String(text));
    pos = String(pos).toLowerCase();
    if (pos === 'beforeend') this.appendChild(t);
    else if (pos === 'afterbegin') this.insertBefore(t, this.__children[0] || null);
    else if (pos === 'beforebegin' && this.__parent) this.__parent.insertBefore(t, this);
    else if (pos === 'afterend' && this.__parent) this.__parent.insertBefore(t, this.nextSibling);
  };

  // ---- modern convenience DOM APIs ----
  function nodesFromArgs(args) {
    var out = [];
    for (var i = 0; i < args.length; i++) {
      var a = args[i];
      if (a === null || a === undefined) continue;
      if (a.nodeType === 11) {
        var fk = a.__children.slice();
        for (var j = 0; j < fk.length; j++) out.push(fk[j]);
        a.__children = [];
        syncChildren(a);
      } else if (typeof a === 'string' || typeof a === 'number') {
        out.push(doc.createTextNode(String(a)));
      } else if (a.nodeType) {
        out.push(a);
      }
    }
    return out;
  }
  elProto.append = function () { var ns = nodesFromArgs(arguments); for (var i = 0; i < ns.length; i++) this.appendChild(ns[i]); };
  elProto.prepend = function () { var ns = nodesFromArgs(arguments); var ref = this.__children[0] || null; for (var i = 0; i < ns.length; i++) this.insertBefore(ns[i], ref); };
  elProto.replaceChildren = function () {
    var ns = nodesFromArgs(arguments);
    var old = this.__children.slice();
    for (var i = 0; i < old.length; i++) this.removeChild(old[i]);
    for (var j = 0; j < ns.length; j++) this.appendChild(ns[j]);
  };
  elProto.replaceWith = function () {
    if (!this.__parent) return;
    var ns = nodesFromArgs(arguments);
    var parent = this.__parent;
    for (var i = 0; i < ns.length; i++) parent.insertBefore(ns[i], this);
    parent.removeChild(this);
  };
  elProto.before = function () {
    if (!this.__parent) return;
    var ns = nodesFromArgs(arguments);
    for (var i = 0; i < ns.length; i++) this.__parent.insertBefore(ns[i], this);
  };
  elProto.after = function () {
    if (!this.__parent) return;
    var ns = nodesFromArgs(arguments);
    var ref = this.nextSibling;
    for (var i = 0; i < ns.length; i++) this.__parent.insertBefore(ns[i], ref);
  };
  elProto.matches = function (sel) { return !!rp({ op: 'matches', id: this.__id, sel: String(sel) }); };
  elProto.matchesSelector = elProto.matches;
  elProto.webkitMatchesSelector = elProto.matches;
  elProto.closest = function (sel) {
    var cur = this;
    while (cur && cur.nodeType === 1) {
      if (cur.matches(sel)) return cur;
      cur = cur.parentElement;
    }
    return null;
  };
  elProto.getRootNode = function () {
    var cur = this;
    while (cur.__parent) cur = cur.__parent;
    if (cur === htmlEl || cur === bodyEl) return doc;
    return cur;
  };
  elProto.getAttributeNames = function () { return Object.keys(this.__attrs); };
  elProto.handleEvent = function () {};

  // ---- canvas ----
  elProto.getContext = function (type) {
    if (this.__tag !== 'canvas') return null;
    var t = String(type).toLowerCase();
    if (t === 'webgl' || t === 'experimental-webgl') {
      if (!this.__canvasId) {
        this.__canvasId = rp({ op: 'cvcreate', id: this.__id });
        if (!this.__canvasId) return null;
        canvases[this.__canvasId] = { node: this.__id, el: this };
      }
      if (!this.__gl) this.__gl = new RPWebGLRenderingContext(this.__canvasId, this.__id, this);
      return this.__gl;
    }
    if (t !== '2d') {
      warnOnce('ctx:' + t, 'canvas context "' + type + '" is not supported by the built-in engine (2d and webgl)');
      return null;
    }
    if (!this.__canvasId) {
      this.__canvasId = rp({ op: 'cvcreate', id: this.__id });
      if (!this.__canvasId) return null;
      canvases[this.__canvasId] = { node: this.__id, el: this };
    }
    if (!this.__ctx) this.__ctx = new RPCanvasRenderingContext2D(this.__canvasId, this.__id, this);
    return this.__ctx;
  };
  elProto.toDataURL = function (type) {
    warnOnce('toDataURL', 'canvas.toDataURL is not supported by the built-in engine');
    return 'data:,';
  };
  elProto.toBlob = function (cb) { if (typeof cb === 'function') G.setTimeout(function () { cb(null); }, 0); };

  elProto.__getZ = function () { return 0; };

  // ---- properties ----
  defProp(elProto, 'id', function () { return this.__attrs.id || ''; }, function (v) { this.setAttribute('id', v); });
  defProp(elProto, 'className', function () { return this.__attrs['class'] || ''; }, function (v) { this.setAttribute('class', v); });
  defProp(elProto, 'src', function () { return this.__attrs.src || ''; }, function (v) { this.setAttribute('src', v); });
  defProp(elProto, 'href', function () { return this.__attrs.href || ''; }, function (v) { this.setAttribute('href', v); });
  defProp(elProto, 'title', function () { return this.__attrs.title || ''; }, function (v) { this.setAttribute('title', v); });
  defProp(elProto, 'alt', function () { return this.__attrs.alt || ''; }, function (v) { this.setAttribute('alt', v); });
  defProp(elProto, 'name', function () { return this.__attrs.name || ''; }, function (v) { this.setAttribute('name', v); });
  defProp(elProto, 'type', function () { return this.__attrs.type || ''; }, function (v) { this.setAttribute('type', v); });
  defProp(elProto, 'placeholder', function () { return this.__attrs.placeholder || ''; }, function (v) { this.setAttribute('placeholder', v); });
  defProp(elProto, 'rel', function () { return this.__attrs.rel || ''; }, function (v) { this.setAttribute('rel', v); });
  defProp(elProto, 'value', function () { return this.__attrs.value || ''; }, function (v) { this.__attrs.value = String(v); rp({ op: 'attr', id: this.__id, name: 'value', value: String(v) }); });
  defProp(elProto, 'checked', function () { return Object.prototype.hasOwnProperty.call(this.__attrs, 'checked'); }, function (v) { if (v) this.setAttribute('checked', ''); else this.removeAttribute('checked'); });
  defProp(elProto, 'disabled', function () { return Object.prototype.hasOwnProperty.call(this.__attrs, 'disabled'); }, function (v) { if (v) this.setAttribute('disabled', ''); else this.removeAttribute('disabled'); });
  defProp(elProto, 'hidden', function () {
    return Object.prototype.hasOwnProperty.call(this.__attrs, 'hidden');
  }, function (v) {
    if (v) {
      this.setAttribute('hidden', '');
      if (this.__shownDisplay === undefined) this.__shownDisplay = this.style.display || '';
      if (this.style.display !== 'none') this.style.display = 'none';
    } else {
      this.removeAttribute('hidden');
      if (this.__shownDisplay !== undefined) {
        var prev = this.__shownDisplay;
        this.__shownDisplay = undefined;
        if (this.style.display === 'none') this.style.display = prev;
      }
    }
  });
  defProp(elProto, 'style', function () { return this.__getStyle(); }, function (v) { this.__getStyle().cssText = v; });
  defProp(elProto, 'classList', function () { return this.__getClassList(); });
  defProp(elProto, 'dataset', function () { return this.__getDataset(); });
  defProp(elProto, 'width', function () {
    if (this.__tag === 'canvas') { var w = parseInt(this.__attrs.width, 10); return isNaN(w) ? 300 : w; }
    if (this.__tag === 'img') { var w2 = parseInt(this.__attrs.width, 10); return isNaN(w2) ? this.naturalWidth : w2; }
    var w3 = parseInt(this.__attrs.width, 10); return isNaN(w3) ? 0 : w3;
  }, function (v) { this.setAttribute('width', String(v)); });
  defProp(elProto, 'height', function () {
    if (this.__tag === 'canvas') { var h = parseInt(this.__attrs.height, 10); return isNaN(h) ? 150 : h; }
    if (this.__tag === 'img') { var h2 = parseInt(this.__attrs.height, 10); return isNaN(h2) ? this.naturalHeight : h2; }
    var h3 = parseInt(this.__attrs.height, 10); return isNaN(h3) ? 0 : h3;
  }, function (v) { this.setAttribute('height', String(v)); });
  defProp(elProto, 'textContent', function () { return textOf(this); }, function (v) { setTextOf(this, v); });
  defProp(elProto, 'innerText', function () { return textOf(this); }, function (v) { setTextOf(this, v); });
  defProp(elProto, 'innerHTML', function () { return serializeNode(this); }, function (v) { setHTMLOf(this, v); });
  defProp(elProto, 'outerHTML', function () { return serializeNode(this); });
  defProp(elProto, 'currentSrc', function () { return this.__attrs.src || ''; });
  defProp(elProto, 'crossOrigin', function () { return null; }, function () {});
  defProp(elProto, 'volume', function () {
    return isMediaEl(this) ? ensureMedia(this).volume : 1;
  }, function (v) {
    if (!isMediaEl(this)) return;
    var st = ensureMedia(this);
    var n = Number(v);
    st.volume = isFinite(n) ? Math.max(0, Math.min(1, n)) : 1;
    this.__mediaAudio('volume');
  });
  defProp(elProto, 'currentTime', function () {
    return isMediaEl(this) ? ensureMedia(this).currentTime : 0;
  }, function (v) {
    if (!isMediaEl(this)) return;
    var st = ensureMedia(this);
    var n = Number(v);
    if (!isFinite(n) || n < 0) n = 0;
    if (st.duration > 0 && n > st.duration) n = st.duration;
    st.currentTime = n;
    st.ended = false;
    st.lastTimeupdate = state.now;
    mediaRequestFrame(this, n * 1000);
    if (!st.paused) this.__mediaAudio('seek');
  });
  defProp(elProto, 'loop', function () { return this.hasAttribute('loop'); }, function (v) {
    if (v) this.setAttribute('loop', '');
    else { this.removeAttribute('loop'); if (isMediaEl(this)) ensureMedia(this).loop = false; }
  });
  defProp(elProto, 'autoplay', function () { return this.hasAttribute('autoplay'); }, function (v) {
    if (v) this.setAttribute('autoplay', '');
    else { this.removeAttribute('autoplay'); if (isMediaEl(this)) ensureMedia(this).autoplay = false; }
  });
  defProp(elProto, 'muted', function () { return isMediaEl(this) ? !!ensureMedia(this).muted : this.hasAttribute('muted'); }, function (v) {
    if (v) {
      this.setAttribute('muted', '');
    } else {
      this.removeAttribute('muted');
      if (isMediaEl(this)) { ensureMedia(this).muted = false; this.__mediaAudio('volume'); }
    }
  });
  defProp(elProto, 'paused', function () { return isMediaEl(this) ? ensureMedia(this).paused : true; });
  defProp(elProto, 'ended', function () { return isMediaEl(this) ? ensureMedia(this).ended : false; });
  defProp(elProto, 'duration', function () { return isMediaEl(this) ? ensureMedia(this).duration : NaN; });
  defProp(elProto, 'readyState', function () { return isMediaEl(this) ? ensureMedia(this).readyState : 0; });
  defProp(elProto, 'error', function () {
    if (!isMediaEl(this)) return null;
    return ensureMedia(this).error ? { code: 4, message: 'media could not be loaded' } : null;
  });
  elProto.play = function () {
    if (!isMediaEl(this)) return Promise.resolve();
    var st = ensureMedia(this);
    if (!st.loaded && !st.error && (this.__attrs.src || '')) this.__mediaReload();
    if (st.error || !st.loaded) return Promise.resolve();
    if (!st.paused) return Promise.resolve();
    st.paused = false;
    st.ended = false;
    st.lastNow = state.now;
    this.__mediaAudio('play');
    dispatchEventFull(this, new RPEvent('play', {}));
    dispatchEventFull(this, new RPEvent('playing', {}));
    return Promise.resolve();
  };
  elProto.pause = function () {
    if (!isMediaEl(this)) return;
    var st = ensureMedia(this);
    if (st.paused) return;
    st.paused = true;
    this.__mediaAudio('pause');
    dispatchEventFull(this, new RPEvent('pause', {}));
  };
  elProto.load = function () { if (isMediaEl(this)) this.__mediaReload(); };
  elProto.canPlayType = function (type) {
    var t = String(type || '').toLowerCase();
    if (t.indexOf('video/') === 0 || t.indexOf('audio/') === 0) return 'maybe';
    return '';
  };

  // ---- text nodes ----
  function RPText(id, text) {
    this.__id = id;
    this.__listeners = {};
    this.__parent = null;
    this.nodeType = 3;
    this.nodeName = '#text';
    this.tagName = undefined;
    this.data = String(text);
    this.parentNode = null;
    this.parentElement = null;
    this.previousSibling = null; this.nextSibling = null;
    this.previousElementSibling = null; this.nextElementSibling = null;
    this.ownerDocument = doc;
  }
  defProp(RPText.prototype, 'nodeValue', function () { return this.data; }, function (v) { this.data = String(v); rp({ op: 'textnode', id: this.__id, text: this.data }); });
  defProp(RPText.prototype, 'textContent', function () { return this.data; }, function (v) { this.data = String(v); rp({ op: 'textnode', id: this.__id, text: this.data }); });
  defProp(RPText.prototype, 'length', function () { return this.data.length; });
  RPText.prototype.remove = function () { if (this.__parent) this.__parent.removeChild(this); else rp({ op: 'remove', id: this.__id }); };
  RPText.prototype.addEventListener = function (type, fn, options) { addListener(this, type, fn, options); };
  RPText.prototype.removeEventListener = function (type, fn, options) { removeListener(this, type, fn, options); };
  RPText.prototype.cloneNode = function () { return doc.createTextNode(this.data); };
  RPText.prototype.appendData = function (s) { this.data += String(s); rp({ op: 'textnode', id: this.__id, text: this.data }); };
  RPText.prototype.__rpNode = true;

  function buildTree(tree) {
    if (!tree) return null;
    if (tree.type === 'text') {
      var t = new RPText(tree.id, tree.text || '');
      byId[tree.id] = t;
      return t;
    }
    if (tree.type === 'element') {
      var el = new RPElement(tree.id, tree.tag, tree.attrs);
      el.ownerDocument = doc;
      byId[tree.id] = el;
      var kids = tree.children || [];
      for (var i = 0; i < kids.length; i++) {
        var c = buildTree(kids[i]);
        if (c) { c.__parent = el; el.__children.push(c); }
      }
      syncChildren(el);
      return el;
    }
    if (tree.type === 'document') {
      var roots = [];
      var dkids = tree.children || [];
      for (var j = 0; j < dkids.length; j++) {
        var n = buildTree(dkids[j]);
        if (n) roots.push(n);
      }
      return roots;
    }
    return null;
  }

  // ------------------------------------------------------------------
  // WebGL 1 subset façade (software rasteriser in the host)
  // ------------------------------------------------------------------
  var GL_CONST = {
    DEPTH_BUFFER_BIT: 0x0100, COLOR_BUFFER_BIT: 0x4000,
    POINTS: 0, LINES: 1, LINE_LOOP: 2, LINE_STRIP: 3, TRIANGLES: 4, TRIANGLE_STRIP: 5, TRIANGLE_FAN: 6,
    ZERO: 0, ONE: 1, SRC_ALPHA: 0x0302, ONE_MINUS_SRC_ALPHA: 0x0303, DST_ALPHA: 0x0304, ONE_MINUS_DST_ALPHA: 0x0305,
    ARRAY_BUFFER: 0x8892, ELEMENT_ARRAY_BUFFER: 0x8893, STATIC_DRAW: 0x88E4, DYNAMIC_DRAW: 0x88E8, STREAM_DRAW: 0x88E0,
    FLOAT: 0x1406, INT: 0x1404, UNSIGNED_BYTE: 0x1401, UNSIGNED_SHORT: 0x1403,
    VERTEX_SHADER: 0x8B31, FRAGMENT_SHADER: 0x8B30, COMPILE_STATUS: 0x8B81, LINK_STATUS: 0x8B82,
    ACTIVE_ATTRIBUTES: 0x8B89, ACTIVE_UNIFORMS: 0x8B86, NO_ERROR: 0, NONE: 0,
    TEXTURE_2D: 0x0DE1, TEXTURE0: 0x84C0, RGBA: 0x1908, RGB: 0x1907, LUMINANCE: 0x1909, ALPHA: 0x1906,
    NEAREST: 0x2600, LINEAR: 0x2601, CLAMP_TO_EDGE: 0x812F, REPEAT: 0x2901,
    TEXTURE_MIN_FILTER: 0x2801, TEXTURE_MAG_FILTER: 0x2800, TEXTURE_WRAP_S: 0x2802, TEXTURE_WRAP_T: 0x2803,
    BLEND: 0x0BE2, DEPTH_TEST: 0x0B71, SCISSOR_TEST: 0x0C11, CULL_FACE: 0x0B44,
    UNPACK_FLIP_Y_WEBGL: 0x9240, UNPACK_PREMULTIPLY_ALPHA_WEBGL: 0x9241,
    VIEWPORT: 0x0BA2, VERSION: 0x1F02, RENDERER: 0x1F01, VENDOR: 0x1F00, SHADING_LANGUAGE_VERSION: 0x8B8C,
    MAX_TEXTURE_SIZE: 0x0D33, MAX_VERTEX_ATTRIBS: 0x8869, MAX_TEXTURE_IMAGE_UNITS: 0x8872,
    FRAMEBUFFER: 0x8D40, RENDERBUFFER: 0x8D41, COLOR_ATTACHMENT0: 0x8CE0, DEPTH_ATTACHMENT: 0x8D00,
    FLOAT_VEC2: 0x8B50, FLOAT_VEC3: 0x8B51, FLOAT_VEC4: 0x8B52, FLOAT_MAT2: 0x8B5A, FLOAT_MAT3: 0x8B5B, FLOAT_MAT4: 0x8B5C,
    SAMPLER_2D: 0x8B5E, HIGH_FLOAT: 0x8DF2, MEDIUM_FLOAT: 0x8DF1, LOW_FLOAT: 0x8DF0
  };
  function glArr(x) {
    if (!x || typeof x === 'string') return [];
    if (typeof x.length !== 'number') return [];
    var out = [];
    for (var i = 0; i < x.length; i++) out.push(Number(x[i]));
    return out;
  }
  function RPWebGLRenderingContext(canvasId, nodeId, canvasEl) {
    this.__canvas = canvasId;
    this.__node = nodeId;
    this.canvas = canvasEl || null;
    this.__listeners = {};
    this.drawingBufferWidth = canvasEl ? canvasEl.width : 300;
    this.drawingBufferHeight = canvasEl ? canvasEl.height : 150;
  }
  var glProto = RPWebGLRenderingContext.prototype;
  for (var glk in GL_CONST) { if (Object.prototype.hasOwnProperty.call(GL_CONST, glk)) glProto[glk] = GL_CONST[glk]; }
  glProto.__op = function (m, a) { return rp({ op: 'gl', id: this.__canvas, m: m, a: a || [] }); };
  glProto.clearColor = function (r, g, b, a) { this.__op('clearColor', [Number(r), Number(g), Number(b), Number(a)]); };
  glProto.clearDepth = function () {};
  glProto.clear = function (mask) { this.__op('clear', [Number(mask) || 0x4000]); };
  glProto.viewport = function (x, y, w, h) { this.__op('viewport', [Number(x), Number(y), Number(w), Number(h)]); };
  glProto.scissor = function (x, y, w, h) { this.__op('scissor', [Number(x), Number(y), Number(w), Number(h)]); };
  glProto.enable = function (c) { this.__op('enable', [Number(c)]); };
  glProto.disable = function (c) { this.__op('disable', [Number(c)]); };
  glProto.blendFunc = function (s, d) { this.__op('blendFunc', [Number(s), Number(d)]); };
  glProto.blendFuncSeparate = function (s, d) { this.__op('blendFunc', [Number(s), Number(d)]); };
  glProto.blendEquation = function () {};
  glProto.depthFunc = function () {};
  glProto.depthMask = function () {};
  glProto.colorMask = function () {};
  glProto.cullFace = function () {};
  glProto.frontFace = function () {};
  glProto.pixelStorei = function (p, v) { this.__op('pixelStorei', [Number(p), !!v]); };
  glProto.createShader = function (t) { return this.__op('createShader', [Number(t)]); };
  glProto.shaderSource = function (s, src) { this.__op('shaderSource', [s, String(src)]); };
  glProto.compileShader = function (s) { this.__op('compileShader', [s]); };
  glProto.getShaderParameter = function (s, p) { return this.__op('getShaderParameter', [s, Number(p)]); };
  glProto.getShaderInfoLog = function (s) { return this.__op('getShaderInfoLog', [s]) || ''; };
  glProto.deleteShader = function (s) { this.__op('deleteShader', [s]); };
  glProto.createProgram = function () { return this.__op('createProgram', []); };
  glProto.attachShader = function (p, s) { this.__op('attachShader', [p, s]); };
  glProto.detachShader = function () {};
  glProto.bindAttribLocation = function (p, i, n) { this.__op('bindAttribLocation', [p, Number(i), String(n)]); };
  glProto.linkProgram = function (p) { this.__op('linkProgram', [p]); };
  glProto.getProgramParameter = function (p, pn) { return this.__op('getProgramParameter', [p, Number(pn)]); };
  glProto.getProgramInfoLog = function (p) { return this.__op('getProgramInfoLog', [p]) || ''; };
  glProto.useProgram = function (p) { this.__op('useProgram', [p || 0]); };
  glProto.deleteProgram = function (p) { this.__op('deleteProgram', [p]); };
  glProto.getAttribLocation = function (p, n) { var v = this.__op('getAttribLocation', [p, String(n)]); return (v === null || v === undefined) ? -1 : v; };
  glProto.getUniformLocation = function (p, n) { return this.__op('getUniformLocation', [p, String(n)]); };
  glProto.getActiveAttrib = function () { return { name: '', size: 1, type: GL_CONST.FLOAT_VEC4 }; };
  glProto.getActiveUniform = function () { return { name: '', size: 1, type: GL_CONST.FLOAT }; };
  glProto.uniform1f = function (l, x) { if (l !== null && l !== undefined) this.__op('uniform1f', [l, Number(x)]); };
  glProto.uniform1i = function (l, x) { if (l !== null && l !== undefined) this.__op('uniform1i', [l, Number(x)]); };
  glProto.uniform2f = function (l, x, y) { if (l !== null && l !== undefined) this.__op('uniform2f', [l, Number(x), Number(y)]); };
  glProto.uniform3f = function (l, x, y, z) { if (l !== null && l !== undefined) this.__op('uniform3f', [l, Number(x), Number(y), Number(z)]); };
  glProto.uniform4f = function (l, x, y, z, w) { if (l !== null && l !== undefined) this.__op('uniform4f', [l, Number(x), Number(y), Number(z), Number(w)]); };
  glProto.uniform1fv = function (l, v) { if (l !== null && l !== undefined) this.__op('uniform1fv', [l, glArr(v)]); };
  glProto.uniform2fv = function (l, v) { if (l !== null && l !== undefined) this.__op('uniform2fv', [l, glArr(v)]); };
  glProto.uniform3fv = function (l, v) { if (l !== null && l !== undefined) this.__op('uniform3fv', [l, glArr(v)]); };
  glProto.uniform4fv = function (l, v) { if (l !== null && l !== undefined) this.__op('uniform4fv', [l, glArr(v)]); };
  glProto.uniform1iv = glProto.uniform1fv;
  glProto.uniformMatrix2fv = function (l, t, v) { if (l !== null && l !== undefined) this.__op('uniformMatrix2fv', [l, glArr(v)]); };
  glProto.uniformMatrix3fv = function (l, t, v) { if (l !== null && l !== undefined) this.__op('uniformMatrix3fv', [l, glArr(v)]); };
  glProto.uniformMatrix4fv = function (l, t, v) { if (l !== null && l !== undefined) this.__op('uniformMatrix4fv', [l, glArr(v)]); };
  glProto.createBuffer = function () { return this.__op('createBuffer', []); };
  glProto.bindBuffer = function (t, b) { this.__op('bindBuffer', [Number(t), b || 0]); };
  glProto.bufferData = function (t, data) {
    var kind = (Number(t) === GL_CONST.ELEMENT_ARRAY_BUFFER) ? 'u16' : 'f32';
    if (data && data.BYTES_PER_ELEMENT) {
      kind = data.BYTES_PER_ELEMENT === 1 ? 'u8' : (data.BYTES_PER_ELEMENT === 2 ? 'u16' : 'f32');
    }
    this.__op('bufferData', [Number(t), { kind: kind, data: glArr(data) }]);
  };
  glProto.bufferSubData = function () {};
  glProto.deleteBuffer = function () {};
  glProto.enableVertexAttribArray = function (i) { this.__op('enableVertexAttribArray', [Number(i)]); };
  glProto.disableVertexAttribArray = function (i) { this.__op('disableVertexAttribArray', [Number(i)]); };
  glProto.vertexAttribPointer = function (i, size, type, norm, stride, offset) {
    this.__op('vertexAttribPointer', [Number(i), Number(size), Number(type), !!norm, Number(stride), Number(offset)]);
  };
  glProto.drawArrays = function (m, first, count) { this.__op('drawArrays', [Number(m), Number(first), Number(count)]); };
  glProto.drawElements = function (m, count, type, offset) {
    this.__op('drawElements', [Number(m), Number(count), Number(type), Number(offset)]);
  };
  glProto.createTexture = function () { return this.__op('createTexture', []); };
  glProto.bindTexture = function (t, tex) { this.__op('bindTexture', [Number(t), tex || 0]); };
  glProto.activeTexture = function (u) { this.__op('activeTexture', [Number(u)]); };
  glProto.texImage2D = function () {
    var a = arguments;
    if (a.length >= 9 && typeof a[5] === 'number') {
      this.__op('texImage2D', [a[0], a[1], a[2], { width: Number(a[3]), height: Number(a[4]), data: a[8] ? glArr(a[8]) : null }]);
      return;
    }
    var src = a[5];
    if (src && src.__tag === 'canvas') {
      if (!src.__canvasId) {
        src.__canvasId = rp({ op: 'cvcreate', id: src.__id });
        if (src.__canvasId) canvases[src.__canvasId] = { node: src.__id, el: src };
      }
      if (src.__canvasId) this.__op('texImage2D', [a[0], a[1], a[2], { canvas: src.__canvasId }]);
    } else if (src && src.__tag === 'img') {
      this.__op('texImage2D', [a[0], a[1], a[2], { src: src.src || src.__attrs.src || '' }]);
    } else if (src && typeof src.length === 'number') {
      this.__op('texImage2D', [a[0], a[1], a[2], { width: 0, height: 0, data: glArr(src) }]);
    } else {
      this.__op('texImage2D', [a[0], a[1], a[2], { width: 0, height: 0, data: null }]);
    }
  };
  glProto.texParameteri = function (t, p, v) { this.__op('texParameteri', [Number(t), Number(p), Number(v)]); };
  glProto.texParameterf = glProto.texParameteri;
  glProto.generateMipmap = function () {};
  glProto.deleteTexture = function () {};
  glProto.readPixels = function (x, y, w, h) { return glArr(this.__op('readPixels', [Number(x), Number(y), Number(w), Number(h)])); };
  glProto.getParameter = function (p) { return this.__op('getParameter', [Number(p)]); };
  glProto.getError = function () { return 0; };
  glProto.getExtension = function () { return null; };
  glProto.getSupportedExtensions = function () { return []; };
  glProto.getContextAttributes = function () {
    return { alpha: true, antialias: false, depth: false, stencil: false, premultipliedAlpha: true, preserveDrawingBuffer: false };
  };
  glProto.getShaderPrecisionFormat = function () { return { rangeMin: 127, rangeMax: 127, precision: 23 }; };
  glProto.isContextLost = function () { return false; };
  glProto.flush = function () {};
  glProto.finish = function () {};
  glProto.bindFramebuffer = function () {};
  glProto.bindRenderbuffer = function () {};
  glProto.framebufferTexture2D = function () {};
  G.WebGLRenderingContext = RPWebGLRenderingContext;

  // ------------------------------------------------------------------
  // Canvas 2D façade
  // ------------------------------------------------------------------
  function RPCanvasGradient(canvasId, gid) { this.__canvas = canvasId; this.__gid = gid; }
  RPCanvasGradient.prototype.addColorStop = function (offset, color) {
    if (this.__gid > 0) rp({ op: 'cv', id: this.__canvas, m: 'addColorStop', a: [this.__gid, Number(offset), String(color)] });
  };

  function RPCanvasRenderingContext2D(canvasId, nodeId, canvasEl) {
    this.__canvas = canvasId;
    this.__node = nodeId;
    this.canvas = canvasEl || null;
    this.__listeners = {};
    this.__state = defaultCtxState();
    this.__dash = [];
  }
  var ctxProto = RPCanvasRenderingContext2D.prototype;
  ctxProto.__op = function (m, a) {
    return rp({ op: 'cv', id: this.__canvas, m: m, a: a || [] });
  };
  function ctxStyle(name, method, isPaint) {
    Object.defineProperty(ctxProto, name, {
      get: function () { return this.__state[name]; },
      set: function (v) {
        if (isPaint) {
          if (v && typeof v === 'object' && v.__gid !== undefined) {
            this.__state[name] = v;
            this.__op(method, [{ g: v.__gid }]);
            return;
          }
          if (v && typeof v === 'object' && v.__pid !== undefined) {
            this.__state[name] = v;
            this.__op(method, [{ p: v.__pid }]);
            return;
          }
          var s = v === null || v === undefined ? '#000000' : String(v);
          this.__state[name] = s;
          this.__op(method, [s]);
          return;
        }
        if (typeof v === 'number') {
          if (!isFinite(v)) v = 0;
          this.__state[name] = v;
          this.__op(method, [v]);
          return;
        }
        this.__state[name] = v;
        this.__op(method, [String(v)]);
      },
      enumerable: true, configurable: true
    });
  }
  function defaultCtxState() {
    return {
      fillStyle: '#000000', strokeStyle: '#000000', lineWidth: 1, lineCap: 'butt', lineJoin: 'miter',
      miterLimit: 10, globalAlpha: 1, font: '10px sans-serif', textAlign: 'start', textBaseline: 'alphabetic',
      globalCompositeOperation: 'source-over', lineDashOffset: 0, shadowBlur: 0, shadowColor: 'rgba(0, 0, 0, 0)',
      shadowOffsetX: 0, shadowOffsetY: 0, imageSmoothingEnabled: true, filter: 'none'
    };
  }
  ctxProto.__resetState = function () {
    this.__state = defaultCtxState();
    this.__dash = [];
  };
  ctxStyle('fillStyle', 'setFill', true);
  ctxStyle('strokeStyle', 'setStroke', true);
  ctxStyle('lineWidth', 'setLineWidth', false);
  ctxStyle('lineCap', 'setLineCap', false);
  ctxStyle('lineJoin', 'setLineJoin', false);
  ctxStyle('miterLimit', 'setMiterLimit', false);
  ctxStyle('globalAlpha', 'setGlobalAlpha', false);
  ctxStyle('font', 'setFont', false);
  ctxStyle('textAlign', 'setTextAlign', false);
  ctxStyle('textBaseline', 'setTextBaseline', false);
  ctxStyle('globalCompositeOperation', 'setBlend', false);
  ctxStyle('lineDashOffset', 'setLineDashOffset', false);
  ctxStyle('shadowBlur', 'setShadowBlur', false);
  ctxStyle('shadowOffsetX', 'setShadowOffsetX', false);
  ctxStyle('shadowOffsetY', 'setShadowOffsetY', false);
  ctxStyle('shadowColor', 'setShadowColor', false);
  ['imageSmoothingEnabled', 'imageSmoothingQuality', 'filter', 'fontKerning', 'fontStretch', 'fontVariantCaps', 'letterSpacing', 'wordSpacing', 'direction'].forEach(function (name) {
    Object.defineProperty(ctxProto, name, {
      get: function () { return this.__state[name]; },
      set: function (v) { this.__state[name] = v; },
      enumerable: true, configurable: true
    });
  });

  ['save', 'restore', 'beginPath', 'closePath',
    'moveTo', 'lineTo', 'quadraticCurveTo', 'bezierCurveTo', 'rect', 'roundRect', 'arc', 'arcTo', 'ellipse',
    'translate', 'scale', 'rotate', 'transform', 'setTransform', 'resetTransform',
    'fillRect', 'strokeRect', 'clearRect', 'fillText', 'strokeText'
  ].forEach(function (m) {
    ctxProto[m] = function () { return this.__op(m, Array.prototype.slice.call(arguments)); };
  });
  // Path2D: records programmatic path commands and replays them on fill/stroke/clip.
  function RPPath2D() { this.__ops = []; }
  ['moveTo', 'lineTo', 'quadraticCurveTo', 'bezierCurveTo', 'arc', 'arcTo', 'ellipse', 'rect', 'roundRect', 'closePath'].forEach(function (m) {
    RPPath2D.prototype[m] = function () { this.__ops.push([m, Array.prototype.slice.call(arguments)]); };
  });
  RPPath2D.prototype.addPath = function (other) {
    if (other && other.__ops) {
      for (var i = 0; i < other.__ops.length; i++) this.__ops.push(other.__ops[i]);
    }
  };
  G.Path2D = RPPath2D;
  ctxProto.__usePath = function (path) {
    this.__op('beginPath', []);
    for (var i = 0; i < path.__ops.length; i++) this.__op(path.__ops[i][0], path.__ops[i][1]);
  };
  ctxProto.fill = function (a, b) {
    if (a && a.__ops) { this.__usePath(a); return this.__op('fill', b ? [b] : []); }
    return this.__op('fill', Array.prototype.slice.call(arguments));
  };
  ctxProto.stroke = function (a) {
    if (a && a.__ops) { this.__usePath(a); return this.__op('stroke', []); }
    return this.__op('stroke', Array.prototype.slice.call(arguments));
  };
  ctxProto.clip = function (a, b) {
    if (a && a.__ops) { this.__usePath(a); return this.__op('clip', b ? [b] : []); }
    return this.__op('clip', Array.prototype.slice.call(arguments));
  };
  ctxProto.getTransform = function () {
    var r = this.__op('getTransform', []);
    if (!r) return { a: 1, b: 0, c: 0, d: 1, e: 0, f: 0, m11: 1, m12: 0, m21: 0, m22: 1, m41: 0, m42: 0 };
    if (typeof r.length === 'number' && r.length >= 6) {
      return { a: +r[0], b: +r[1], c: +r[2], d: +r[3], e: +r[4], f: +r[5], m11: +r[0], m12: +r[1], m21: +r[2], m22: +r[3], m41: +r[4], m42: +r[5] };
    }
    return { a: +r.a, b: +r.b, c: +r.c, d: +r.d, e: +r.e, f: +r.f, m11: +r.a, m12: +r.b, m21: +r.c, m22: +r.d, m41: +r.e, m42: +r.f };
  };
  ctxProto.measureText = function (text) {
    var r = this.__op('measureText', [String(text)]);
    var w = r && typeof r.width === 'number' ? r.width : 0;
    var asc = r && typeof r.actualBoundingBoxAscent === 'number' ? r.actualBoundingBoxAscent : 0;
    var desc = r && typeof r.actualBoundingBoxDescent === 'number' ? r.actualBoundingBoxDescent : 0;
    return { width: w, actualBoundingBoxAscent: asc, actualBoundingBoxDescent: desc, fontBoundingBoxAscent: asc, fontBoundingBoxDescent: desc, actualBoundingBoxLeft: 0, actualBoundingBoxRight: w };
  };
  ctxProto.createLinearGradient = function (x0, y0, x1, y1) {
    var r = this.__op('createLinearGradient', [x0, y0, x1, y1]);
    if (!r || r.g === undefined) return new RPCanvasGradient(this.__canvas, -1);
    return new RPCanvasGradient(this.__canvas, r.g);
  };
  ctxProto.createRadialGradient = function (x0, y0, r0, x1, y1, r1) {
    var r = this.__op('createRadialGradient', [x0, y0, r0, x1, y1, r1]);
    if (!r || r.g === undefined) return new RPCanvasGradient(this.__canvas, -1);
    return new RPCanvasGradient(this.__canvas, r.g);
  };
  ctxProto.createConicGradient = function () {
    warnOnce('conic', 'createConicGradient is not supported by the built-in engine');
    return new RPCanvasGradient(this.__canvas, -1);
  };
  function RPCanvasPattern(pid) { this.__pid = pid; }
  RPCanvasPattern.prototype.setTransform = function () {};
  ctxProto.createPattern = function (src, repetition) {
    if (!src) return null;
    var s = null;
    if (src.__imgId) s = { i: src.__imgId };
    else if (src.__canvasId) s = { c: src.__canvasId };
    else if (src.nodeType === 1 && src.__tag === 'img') {
      if (!src.__imgId && src.__attrs.src) src.__loadSrc(src.__attrs.src);
      if (src.__imgId) s = { i: src.__imgId };
    }
    if (!s) return null;
    var r = this.__op('createPattern', [s, String(repetition || 'repeat')]);
    if (!r || r.p === undefined) return null;
    return new RPCanvasPattern(r.p);
  };
  ctxProto.drawImage = function (src) {
    var s = null;
    if (src && src.__ctx && src.__canvasId) s = { c: src.__canvasId };
    else if (src && src.__canvasId) s = { c: src.__canvasId };
    else if (src && src.nodeType === 1 && src.__tag === 'canvas') {
      if (src.__canvasId) s = { c: src.__canvasId };
    } else if (src && src.__imgId) s = { i: src.__imgId };
    else if (src && src.__id && (src.nodeType === 3 || src.nodeType === 9)) s = null;
    else if (src && src.__id && src.__tag === 'img') {
      if (!src.__imgId && src.__attrs.src) src.__loadSrc(src.__attrs.src);
      if (src.__imgId) s = { i: src.__imgId };
    }
    if (!s) return;
    var args = [s];
    for (var i = 1; i < arguments.length; i++) {
      var a = arguments[i];
      if (a && typeof a === 'object' && typeof a.length === 'number' && a.length === 4) args.push(a[0], a[1], a[2], a[3]);
      else args.push(a);
    }
    this.__op('drawImage', args);
  };
  function RPImageData(a, b, c) {
    if (a && typeof a === 'object' && typeof a.length === 'number') {
      this.data = (typeof Uint8ClampedArray !== 'undefined') ? new Uint8ClampedArray(a) : Array.prototype.slice.call(a);
      this.width = b | 0; this.height = c | 0;
    } else {
      this.width = Math.max(0, a | 0); this.height = Math.max(0, b | 0);
      this.data = (typeof Uint8ClampedArray !== 'undefined') ? new Uint8ClampedArray(this.width * this.height * 4) : [];
    }
  }
  G.ImageData = RPImageData;
  ctxProto.getImageData = function (sx, sy, sw, sh) {
    var r = this.__op('getImageData', [sx, sy, sw, sh]);
    if (!r) return new RPImageData(0, 0);
    var img = new RPImageData(r.w | 0, r.h | 0);
    if (typeof r.b64 === 'string') {
      var bytes = base64ToBytes(r.b64);
      if (bytes && typeof bytes.length === 'number') img.data = bytes;
    } else if (r.data && typeof r.data.length === 'number') {
      img.data = (typeof Uint8ClampedArray !== 'undefined') ? new Uint8ClampedArray(r.data) : r.data;
    }
    return img;
  };
  ctxProto.createImageData = function (w, h) {
    if (w && typeof w === 'object') { h = w.height; w = w.width; }
    w = Math.max(0, w | 0); h = Math.max(0, h | 0);
    if (w > 8192) w = 8192;
    if (h > 8192) h = 8192;
    return new RPImageData(w, h);
  };
  ctxProto.putImageData = function (img, dx, dy) {
    if (!img || !img.data) return;
    var payload = { width: img.width | 0, height: img.height | 0, b64: bytesToBase64(img.data) };
    var args = [payload, dx, dy];
    for (var i = 3; i < arguments.length; i++) args.push(arguments[i]);
    return this.__op('putImageData', args);
  };
  ctxProto.setLineDash = function (arr) {
    var a = [];
    if (arr && typeof arr.length === 'number') for (var i = 0; i < arr.length; i++) a.push(Number(arr[i]) || 0);
    this.__dash = a;
    this.__op('setLineDash', [a]);
  };
  ctxProto.getLineDash = function () { return this.__dash.slice(); };
  ctxProto.isPointInPath = function () { return false; };
  ctxProto.isPointInStroke = function () { return false; };
  ctxProto.reset = function () {
    this.__resetState();
    this.__op('reset', []);
  };
  ctxProto.getContextAttributes = function () { return { alpha: true, desynchronized: false, willReadFrequently: false }; };
  ctxProto.isContextLost = function () { return false; };
  ctxProto.drawFocusIfNeeded = function () {};
  ctxProto.addEventListener = function (type, fn, options) { addListener(this, type, fn, options); };
  ctxProto.removeEventListener = function (type, fn, options) { removeListener(this, type, fn, options); };

  function OffscreenCanvas(w, h) {
    this.__w = w === undefined ? 300 : Math.max(1, w | 0);
    this.__h = h === undefined ? 150 : Math.max(1, h | 0);
    this.__canvasId = 0;
    this.__ctx = null;
  }
  OffscreenCanvas.prototype.__resize = function () {
    if (this.__canvasId) {
      rp({ op: 'cvresize', id: this.__canvasId, w: this.__w, h: this.__h });
      if (this.__ctx && this.__ctx.__resetState) this.__ctx.__resetState();
    }
  };
  Object.defineProperty(OffscreenCanvas.prototype, 'width', {
    get: function () { return this.__w; },
    set: function (v) { this.__w = Math.max(1, v | 0); this.__resize(); },
    enumerable: true, configurable: true
  });
  Object.defineProperty(OffscreenCanvas.prototype, 'height', {
    get: function () { return this.__h; },
    set: function (v) { this.__h = Math.max(1, v | 0); this.__resize(); },
    enumerable: true, configurable: true
  });
  OffscreenCanvas.prototype.getContext = function (type) {
    if (String(type).toLowerCase() !== '2d') {
      warnOnce('offscreen:' + type, 'OffscreenCanvas context "' + type + '" is not supported (only 2d)');
      return null;
    }
    if (!this.__canvasId) {
      this.__canvasId = rp({ op: 'cvcreate', id: 0 });
      if (!this.__canvasId) return null;
      rp({ op: 'cvresize', id: this.__canvasId, w: Math.max(1, this.__w | 0), h: Math.max(1, this.__h | 0) });
      canvases[this.__canvasId] = { node: 0, el: this };
    }
    if (!this.__ctx) this.__ctx = new RPCanvasRenderingContext2D(this.__canvasId, 0, this);
    return this.__ctx;
  };
  OffscreenCanvas.prototype.convertToBlob = function () { return Promise.resolve(null); };
  OffscreenCanvas.prototype.transferToImageBitmap = function () { warnOnce('bitmap', 'ImageBitmap is not supported'); return null; };
  G.OffscreenCanvas = OffscreenCanvas;
  G.CanvasRenderingContext2D = RPCanvasRenderingContext2D;
  G.CanvasGradient = RPCanvasGradient;
  G.CanvasPattern = RPCanvasPattern;
  G.Node = RPElement;
  G.Element = RPElement;
  G.HTMLElement = RPElement;
  G.HTMLCanvasElement = RPElement;
  G.HTMLImageElement = RPElement;
  G.HTMLInputElement = RPElement;
  G.HTMLDivElement = RPElement;
  G.HTMLSpanElement = RPElement;
  G.SVGElement = RPElement;
  G.Text = RPText;

  // ------------------------------------------------------------------
  // Image
  // ------------------------------------------------------------------
  function RPImage(w, h) {
    if (!(this instanceof RPImage)) return new RPImage(w, h);
    this.__listeners = {};
    this.__w = w; this.__h = h;
    this.width = w || 0;
    this.height = h || 0;
    this.naturalWidth = 0; this.naturalHeight = 0;
    this.complete = false;
    this.onload = null; this.onerror = null;
    this.__id = 0; this.__imgId = 0;
    this.__src = '';
    this.crossOrigin = null;
    this.decoding = 'auto';
    this.alt = '';
    this.nodeType = 0;
  }
  Object.defineProperty(RPImage.prototype, 'src', {
    get: function () { return this.__src; },
    set: function (v) {
      v = String(v);
      this.__src = v;
      var img = this;
      img.complete = false;
      var res = rp({ op: 'image', src: v });
      if (res) {
        img.__id = res.i;
        img.__imgId = res.i;
        img.naturalWidth = res.w;
        img.naturalHeight = res.h;
        if (!img.width) img.width = res.w;
        if (!img.height) img.height = res.h;
        img.complete = true;
        G.setTimeout(function () {
          var ev = new RPEvent('load', {});
          if (typeof img.onload === 'function') { try { img.onload.call(img, ev); } catch (e) { logLine('error', 'image onload: ' + errText(e)); } }
          var arr = img.__listeners.load;
          if (arr) { arr = arr.slice(); for (var i = 0; i < arr.length; i++) { try { arr[i].fn.call(img, ev); } catch (e2) { logLine('error', errText(e2)); } } }
        }, 0);
      } else {
        img.__id = 0; img.__imgId = 0;
        img.naturalWidth = 0; img.naturalHeight = 0;
        img.complete = true;
        G.setTimeout(function () {
          var ev = new RPEvent('error', {});
          if (typeof img.onerror === 'function') { try { img.onerror.call(img, ev); } catch (e) { logLine('error', 'image onerror: ' + errText(e)); } }
        }, 0);
      }
    },
    enumerable: true, configurable: true
  });
  RPImage.prototype.addEventListener = function (type, fn, options) { addListener(this, type, fn, options); };
  RPImage.prototype.removeEventListener = function (type, fn) { removeListener(this, type, fn); };
  RPImage.prototype.decode = function () { return Promise.resolve(); };
  G.Image = RPImage;

  // ------------------------------------------------------------------
  // Document
  // ------------------------------------------------------------------
  doc = {
    __listeners: {},
    __children: [],
    __isDocument: true,
    nodeType: 9,
    nodeName: '#document',
    readyState: 'loading',
    title: '',
    cookie: '',
    visibilityState: 'visible',
    hidden: false,
    fullscreenElement: null,
    fullscreenEnabled: false,
    pointerLockElement: null,
    characterSet: 'UTF-8',
    charset: 'UTF-8',
    compatMode: 'CSS1Compat',
    documentElement: null,
    head: null,
    body: null,
    defaultView: null,
    location: null,
    currentScript: null,
    activeElement: null,
    styleSheets: [],
    fonts: null,
    createElement: function (tag) {
      var lower = String(tag).toLowerCase();
      var id = rp({ op: 'create', tag: lower });
      if (id === null || id === undefined) throw new Error('DOM node limit reached');
      var el = new RPElement(id, lower, {});
      el.ownerDocument = doc;
      byId[id] = el;
      return el;
    },
    createElementNS: function (ns, tag) { return doc.createElement(tag); },
    createTextNode: function (text) {
      var id = rp({ op: 'createText', text: String(text) });
      if (id === null || id === undefined) throw new Error('DOM node limit reached');
      var t = new RPText(id, String(text));
      t.ownerDocument = doc;
      byId[id] = t;
      return t;
    },
    createComment: function (text) {
      var t = new RPText(0, '');
      t.nodeType = 8;
      t.nodeName = '#comment';
      t.data = String(text);
      return t;
    },
    createDocumentFragment: function () {
      var frag = {
        nodeType: 11, nodeName: '#document-fragment', __children: [], childNodes: [], children: [],
        appendChild: function (c) { if (c.__parent) c.__parent.removeChild(c); this.__children.push(c); c.__parent = null; syncChildren(this); return c; },
        removeChild: function (c) { var i = this.__children.indexOf(c); if (i >= 0) { this.__children.splice(i, 1); syncChildren(this); } return c; },
        querySelector: function (sel) { return doc.querySelector(sel); },
        addEventListener: function () {}, removeEventListener: function () {}
      };
      return frag;
    },
    getElementById: function (id) {
      var n = rp({ op: 'getById', id: String(id) });
      if (n === null || n === undefined) return null;
      return byId[n] || null;
    },
    querySelector: function (sel) {
      var r = rp({ op: 'query', sel: String(sel), root: 0 });
      if (r && r.length) return byId[r[0]] || null;
      return null;
    },
    querySelectorAll: function (sel) {
      var r = rp({ op: 'query', sel: String(sel), root: 0 }) || [];
      var arr = [];
      for (var i = 0; i < r.length; i++) { var w = byId[r[i]]; if (w) arr.push(w); }
      return makeNodeList(arr);
    },
    getElementsByTagName: function (tag) {
      tag = String(tag).toLowerCase();
      return doc.querySelectorAll(tag === '*' ? '*' : tag);
    },
    getElementsByClassName: function (cls) {
      var parts = String(cls).trim().split(/\s+/).filter(Boolean);
      if (!parts.length) return makeNodeList([]);
      return doc.querySelectorAll(parts.map(function (c) { return '.' + escapeSelIdent(c); }).join(''));
    },
    getElementsByName: function (name) {
      var r = rp({ op: 'query', sel: '[name="' + String(name).replace(/"/g, '\\"') + '"]', root: 0 }) || [];
      var arr = [];
      for (var i = 0; i < r.length; i++) { var w = byId[r[i]]; if (w) arr.push(w); }
      return makeNodeList(arr);
    },
    elementFromPoint: function (x, y) {
      var n = rp({ op: 'hit', x: Number(x), y: Number(y) });
      return n ? (byId[n] || null) : null;
    },
    elementsFromPoint: function (x, y) { var e = doc.elementFromPoint(x, y); return e ? [e] : []; },
    addEventListener: function (type, fn, options) { addListener(doc, type, fn, options); },
    removeEventListener: function (type, fn) { removeListener(doc, type, fn); },
    dispatchEvent: function (evt) { return dispatchEventFull(doc, evt); },
    write: function () { warnOnce('docwrite', 'document.write is not supported by the built-in engine'); },
    writeln: function () { warnOnce('docwrite', 'document.write is not supported by the built-in engine'); },
    open: function () {},
    close: function () {},
    execCommand: function () { return false; },
    hasFocus: function () { return true; },
    exitFullscreen: function () { return Promise.resolve(); },
    exitPointerLock: function () {},
    getSelection: function () { return { removeAllRanges: function () {}, addRange: function () {}, toString: function () { return ''; }, rangeCount: 0 }; },
    createRange: function () { return { setStart: function () {}, setEnd: function () {}, selectNodeContents: function () {}, cloneContents: function () { return doc.createDocumentFragment(); } }; },
    importNode: function (n) { return n; },
    adoptNode: function (n) { return n; }
  };
  doc.__scratch = null;
  doc.defaultView = G;
  doc.fonts = { ready: Promise.resolve(), load: function () { return Promise.resolve([]); }, check: function () { return true; }, addEventListener: function () {}, removeEventListener: function () {} };

  // ------------------------------------------------------------------
  // Window globals
  // ------------------------------------------------------------------
  G.__listeners = {};
  G.addEventListener = function (type, fn, options) { addListener(G, type, fn, options); };
  G.removeEventListener = function (type, fn) { removeListener(G, type, fn); };
  G.dispatchEvent = function (evt) { return dispatchEventFull(G, evt); };
  G.document = doc;
  G.window = G;
  G.self = G;
  G.top = G;
  G.parent = G;
  G.frames = G;

  defProp(G, 'innerWidth', function () { return state.width; });
  defProp(G, 'innerHeight', function () { return state.height; });
  defProp(G, 'outerWidth', function () { return state.width; });
  defProp(G, 'outerHeight', function () { return state.height; });
  defProp(G, 'devicePixelRatio', function () { return 1; });
  defProp(G, 'scrollX', function () { return 0; });
  defProp(G, 'scrollY', function () { return 0; });
  defProp(G, 'pageXOffset', function () { return 0; });
  defProp(G, 'pageYOffset', function () { return 0; });
  defProp(G, 'screenX', function () { return 0; }, function () {});
  defProp(G, 'screenY', function () { return 0; }, function () {});
  defProp(G, 'screenLeft', function () { return 0; }, function () {});
  defProp(G, 'screenTop', function () { return 0; }, function () {});
  defProp(G, 'name', function () { return ''; }, function () {});
  defValue(G, 'screen', { width: 1920, height: 1080, availWidth: 1920, availHeight: 1080, colorDepth: 24, pixelDepth: 24, orientation: { type: 'landscape-primary', angle: 0 } });
  G.scrollTo = function () {};
  G.scrollBy = function () {};
  G.alert = function (m) { logLine('warn', 'alert: ' + m); };
  G.confirm = function () { return false; };
  G.prompt = function () { return null; };
  G.open = function () { return null; };
  G.close = function () {};
  G.stop = function () {};
  G.focus = function () {};
  G.blur = function () {};
  G.find = function () { return false; };
  G.print = function () {};
  G.matchMedia = function (q) {
    var query = String(q);
    var mql = {
      media: query, matches: false, onchange: null,
      addListener: function () {}, removeListener: function () {},
      addEventListener: function () {}, removeEventListener: function () {}, dispatchEvent: function () { return false; }
    };
    try {
      if (/prefers-color-scheme\s*:\s*dark/.test(query)) mql.matches = true;
      if (/prefers-color-scheme\s*:\s*light/.test(query)) mql.matches = false;
      if (/prefers-reduced-motion\s*:\s*reduce/.test(query)) mql.matches = !!G.__rpReducedMotion;
      if (/prefers-reduced-motion\s*:\s*no-preference/.test(query)) mql.matches = !G.__rpReducedMotion;
      if (/orientation\s*:\s*landscape/.test(query)) mql.matches = state.width >= state.height;
      if (/orientation\s*:\s*portrait/.test(query)) mql.matches = state.height > state.width;
      var mw = /\(\s*(min|max)-width\s*:\s*([\d.]+)px\s*\)/.exec(query);
      if (mw) { var v = parseFloat(mw[2]); mql.matches = mw[1] === 'min' ? state.width >= v : state.width <= v; }
      var mh = /\(\s*(min|max)-height\s*:\s*([\d.]+)px\s*\)/.exec(query);
      if (mh) { var v2 = parseFloat(mh[2]); mql.matches = mh[1] === 'min' ? state.height >= v2 : state.height <= v2; }
    } catch (e) {}
    return mql;
  };

  // ---- location ----
  var locationObj = {
    href: 'file:///wallpaper/index.html', protocol: 'file:', host: '', hostname: '', port: '', pathname: '/index.html',
    search: '', hash: '', origin: 'null', reload: function () {}, replace: function () {}, assign: function () {},
    toString: function () { return locationObj.href; }
  };
  G.location = locationObj;
  doc.location = locationObj;

  // ---- navigator ----
  G.navigator = {
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) RustPaper/0.1',
    appName: 'Netscape', appVersion: '5.0 (Windows)', platform: 'Win32', vendor: '', language: 'en-US',
    languages: ['en-US'], hardwareConcurrency: 4, maxTouchPoints: 0, onLine: false, cookieEnabled: true,
    doNotTrack: null, deviceMemory: 8, userAgentData: { platform: 'Windows', mobile: false, brands: [] },
    mediaDevices: {
      getUserMedia: function () { return Promise.reject(new Error('media devices are not available')); },
      enumerateDevices: function () { return Promise.resolve([]); }
    },
    clipboard: {
      writeText: function () { return Promise.resolve(); },
      readText: function () { return Promise.resolve(''); }
    },
    vibrate: function () { return false; },
    geolocation: { getCurrentPosition: function () {}, watchPosition: function () { return 0; }, clearWatch: function () {} }
  };

  // ---- storage ----
  function makeStorage() {
    var data = {};
    var s = {
      getItem: function (k) { k = String(k); return Object.prototype.hasOwnProperty.call(data, k) ? data[k] : null; },
      setItem: function (k, v) { data[String(k)] = String(v); },
      removeItem: function (k) { delete data[String(k)]; },
      clear: function () { data = {}; },
      key: function (i) { var ks = Object.keys(data); return i >= 0 && i < ks.length ? ks[i] : null; }
    };
    Object.defineProperty(s, 'length', { get: function () { return Object.keys(data).length; } });
    return s;
  }
  defValue(G, 'localStorage', makeStorage());
  defValue(G, 'sessionStorage', makeStorage());

  // ---- timers / frames ----
  var timerFns = {};
  function addTimer(fn, delay, rest, repeat) {
    var id = nextTimerId++;
    var d = Number(delay);
    if (!(d >= 0)) d = 0;
    var entry = {
      fn: typeof fn === 'function' ? fn : null,
      code: typeof fn === 'function' ? null : String(fn),
      args: rest,
      due: state.now + d,
      interval: repeat ? Math.max(d, 1) : 0
    };
    timers[id] = entry;
    return id;
  }
  G.setTimeout = function (fn, delay) { return addTimer(fn, delay, Array.prototype.slice.call(arguments, 2), false); };
  G.setInterval = function (fn, delay) { return addTimer(fn, delay, Array.prototype.slice.call(arguments, 2), true); };
  G.clearTimeout = function (id) { delete timers[id]; };
  G.clearInterval = function (id) { delete timers[id]; };
  G.requestAnimationFrame = function (fn) {
    if (typeof fn !== 'function') return 0;
    var id = nextRafId++;
    rafQueue.push({ id: id, fn: fn });
    return id;
  };
  G.cancelAnimationFrame = function (id) {
    for (var i = 0; i < rafQueue.length; i++) {
      if (rafQueue[i].id === id) { rafQueue.splice(i, 1); return; }
    }
  };
  G.requestIdleCallback = function (fn) { return G.setTimeout(function () { fn({ didTimeout: false, timeRemaining: function () { return 4; } }); }, 1); };
  G.cancelIdleCallback = function (id) { delete timers[id]; };
  G.queueMicrotask = function (fn) { Promise.resolve().then(fn); };

  G.performance = {
    now: function () { return state.now; },
    timeOrigin: 0,
    timing: { navigationStart: 0, domLoading: 0, loadEventEnd: 0 },
    mark: function () {}, measure: function () {}, clearMarks: function () {}, clearMeasures: function () {},
    getEntries: function () { return []; }, getEntriesByName: function () { return []; }, getEntriesByType: function () { return []; }
  };

  // ---- console ----
  function fmtArgs(args) {
    var out = [];
    for (var i = 0; i < args.length; i++) {
      var a = args[i];
      if (typeof a === 'string') out.push(a);
      else if (a === null) out.push('null');
      else if (a === undefined) out.push('undefined');
      else if (typeof a === 'object') { try { out.push(JSON.stringify(a)); } catch (e) { out.push(String(a)); } }
      else out.push(String(a));
    }
    return out.join(' ');
  }
  G.console = {
    log: function () { logLine('info', fmtArgs(arguments)); },
    info: function () { logLine('info', fmtArgs(arguments)); },
    debug: function () { logLine('debug', fmtArgs(arguments)); },
    warn: function () { logLine('warn', fmtArgs(arguments)); },
    error: function () { logLine('error', fmtArgs(arguments)); },
    trace: function () { logLine('debug', fmtArgs(arguments)); },
    dir: function () {}, table: function () {}, group: function () {}, groupEnd: function () {}, groupCollapsed: function () {},
    time: function () {}, timeEnd: function () {}, timeLog: function () {}, assert: function () {}, count: function () {}, countReset: function () {},
    clear: function () {}
  };

  // ---- misc web APIs ----
  G.fetch = function (url) { return Promise.reject(new Error('network access is disabled in RustPaper web wallpapers: ' + String(url))); };
  G.createImageBitmap = undefined;
  G.structuredClone = function (v) {
    try { return JSON.parse(JSON.stringify(v)); } catch (e) { return null; }
  };
  var B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  function bytesToBase64(u8) {
    var out = [], len = u8.length, i = 0;
    for (; i + 2 < len; i += 3) {
      var n = (u8[i] << 16) | (u8[i + 1] << 8) | u8[i + 2];
      out.push(B64.charAt((n >> 18) & 63), B64.charAt((n >> 12) & 63), B64.charAt((n >> 6) & 63), B64.charAt(n & 63));
    }
    var rem = len - i;
    if (rem === 1) {
      var n1 = u8[i] << 16;
      out.push(B64.charAt((n1 >> 18) & 63), B64.charAt((n1 >> 12) & 63), '=', '=');
    } else if (rem === 2) {
      var n2 = (u8[i] << 16) | (u8[i + 1] << 8);
      out.push(B64.charAt((n2 >> 18) & 63), B64.charAt((n2 >> 12) & 63), B64.charAt((n2 >> 6) & 63), '=');
    }
    return out.join('');
  }
  function base64ToBytes(b64) {
    var s = String(b64 || ''), len = s.length, out = [];
    var lookup = {};
    for (var k = 0; k < 64; k++) lookup[B64.charAt(k)] = k;
    for (var i = 0; i < len; i += 4) {
      var ch1 = s.charAt(i + 1), ch2 = s.charAt(i + 2), ch3 = s.charAt(i + 3);
      var a = lookup[s.charAt(i)], b = lookup[ch1];
      var c = ch2 === '=' ? 0 : (lookup[ch2] || 0), d = ch3 === '=' ? 0 : (lookup[ch3] || 0);
      if (a === undefined || b === undefined) break;
      var n = (a << 18) | (b << 12) | (c << 6) | d;
      out.push((n >> 16) & 255);
      if (ch2 !== '=' && i + 2 < len) out.push((n >> 8) & 255);
      if (ch3 !== '=' && i + 3 < len) out.push(n & 255);
    }
    return (typeof Uint8ClampedArray !== 'undefined') ? new Uint8ClampedArray(out) : out;
  }
  G.btoa = function (input) {
    var s = String(input), bytes = [];
    for (var i = 0; i < s.length; i++) bytes.push(s.charCodeAt(i) & 255);
    return bytesToBase64(bytes);
  };
  G.atob = function (input) {
    var bytes = base64ToBytes(input), out = '';
    for (var i = 0; i < bytes.length; i++) out += String.fromCharCode(bytes[i]);
    return out;
  };
  function RPTextEncoder() { this.encoding = 'utf-8'; }
  RPTextEncoder.prototype.encode = function (str) {
    var s = String(str === undefined ? '' : str), out = [];
    for (var i = 0; i < s.length; i++) {
      var c = s.charCodeAt(i);
      if (c >= 0xD800 && c <= 0xDBFF && i + 1 < s.length) {
        var lo = s.charCodeAt(i + 1);
        if (lo >= 0xDC00 && lo <= 0xDFFF) { c = 0x10000 + ((c - 0xD800) << 10) + (lo - 0xDC00); i++; }
      }
      if (c < 0x80) out.push(c);
      else if (c < 0x800) out.push(0xC0 | (c >> 6), 0x80 | (c & 63));
      else if (c < 0x10000) out.push(0xE0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      else out.push(0xF0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    }
    return (typeof Uint8Array !== 'undefined') ? new Uint8Array(out) : out;
  };
  function RPTextDecoder(label) { this.encoding = String(label || 'utf-8').toLowerCase(); }
  RPTextDecoder.prototype.decode = function (input) {
    if (!input) return '';
    var bytes = input;
    if (bytes.buffer && typeof bytes.length === 'number' && bytes.BYTES_PER_ELEMENT) bytes = new Uint8Array(bytes.buffer, bytes.byteOffset || 0, bytes.length);
    var out = '', i = 0, n = bytes.length || 0;
    while (i < n) {
      var b = bytes[i++] & 255;
      if (b < 0x80) { out += String.fromCharCode(b); continue; }
      var cp = 0xFFFD;
      if (b >= 0xC2 && b <= 0xDF && i < n) { cp = ((b & 31) << 6) | (bytes[i++] & 63); }
      else if (b >= 0xE0 && b <= 0xEF && i + 1 < n) { cp = ((b & 15) << 12) | ((bytes[i] & 63) << 6) | (bytes[i + 1] & 63); i += 2; }
      else if (b >= 0xF0 && b <= 0xF4 && i + 2 < n) { cp = ((b & 7) << 18) | ((bytes[i] & 63) << 12) | ((bytes[i + 1] & 63) << 6) | (bytes[i + 2] & 63); i += 3; }
      if (cp > 0xFFFF) { cp -= 0x10000; out += String.fromCharCode(0xD800 + (cp >> 10), 0xDC00 + (cp & 1023)); }
      else out += String.fromCharCode(cp);
    }
    return out;
  };
  G.TextEncoder = RPTextEncoder;
  G.TextDecoder = RPTextDecoder;
  function RPURLSearchParams(init) {
    this.__list = [];
    if (typeof init === 'string') {
      var s = init.charAt(0) === '?' ? init.slice(1) : init;
      if (s) {
        var parts = s.split('&');
        for (var i = 0; i < parts.length; i++) {
          if (!parts[i]) continue;
          var eq = parts[i].indexOf('=');
          var k = eq < 0 ? parts[i] : parts[i].slice(0, eq);
          var v = eq < 0 ? '' : parts[i].slice(eq + 1);
          try { this.__list.push([decodeURIComponent(k.replace(/\+/g, ' ')), decodeURIComponent(v.replace(/\+/g, ' '))]); }
          catch (e) { this.__list.push([k, v]); }
        }
      }
    } else if (init && typeof init === 'object') {
      for (var key in init) {
        if (Object.prototype.hasOwnProperty.call(init, key)) this.__list.push([String(key), String(init[key])]);
      }
    }
  }
  RPURLSearchParams.prototype.append = function (k, v) { this.__list.push([String(k), String(v)]); };
  RPURLSearchParams.prototype.set = function (k, v) {
    k = String(k); var found = false, out = [];
    for (var i = 0; i < this.__list.length; i++) {
      if (this.__list[i][0] === k) { if (!found) { out.push([k, String(v)]); found = true; } }
      else out.push(this.__list[i]);
    }
    if (!found) out.push([k, String(v)]);
    this.__list = out;
  };
  RPURLSearchParams.prototype.get = function (k) {
    k = String(k);
    for (var i = 0; i < this.__list.length; i++) if (this.__list[i][0] === k) return this.__list[i][1];
    return null;
  };
  RPURLSearchParams.prototype.getAll = function (k) {
    k = String(k); var out = [];
    for (var i = 0; i < this.__list.length; i++) if (this.__list[i][0] === k) out.push(this.__list[i][1]);
    return out;
  };
  RPURLSearchParams.prototype.has = function (k) { return this.get(k) !== null; };
  RPURLSearchParams.prototype['delete'] = function (k) {
    k = String(k); var out = [];
    for (var i = 0; i < this.__list.length; i++) if (this.__list[i][0] !== k) out.push(this.__list[i]);
    this.__list = out;
  };
  RPURLSearchParams.prototype.toString = function () {
    var parts = [];
    for (var i = 0; i < this.__list.length; i++) {
      parts.push(encodeURIComponent(this.__list[i][0]) + '=' + encodeURIComponent(this.__list[i][1]));
    }
    return parts.join('&');
  };
  RPURLSearchParams.prototype.forEach = function (fn, thisArg) {
    for (var i = 0; i < this.__list.length; i++) fn.call(thisArg, this.__list[i][1], this.__list[i][0], this);
  };
  RPURLSearchParams.prototype.entries = function () { return this.__list.slice(); };
  RPURLSearchParams.prototype.keys = function () { var out = []; for (var i = 0; i < this.__list.length; i++) out.push(this.__list[i][0]); return out; };
  RPURLSearchParams.prototype.values = function () { var out = []; for (var i = 0; i < this.__list.length; i++) out.push(this.__list[i][1]); return out; };
  G.URLSearchParams = RPURLSearchParams;
  function RPURL(url, base) {
    var raw = String(url === undefined ? '' : url);
    var full = raw;
    if (base !== undefined && !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw)) {
      var b = String(base);
      var m0 = /^([a-zA-Z][a-zA-Z0-9+.-]*:)?(\/\/[^\/?#]*)?([^?#]*)/.exec(b) || [];
      if (raw.charAt(0) === '/') full = (m0[1] || 'file:') + (m0[2] || '') + raw;
      else if (raw.charAt(0) === '#') full = b.split('#')[0] + raw;
      else if (raw.charAt(0) === '?') full = b.split('?')[0].split('#')[0] + raw;
      else {
        var dir = (m0[3] || '').replace(/[^\/]*$/, '');
        full = (m0[1] || 'file:') + (m0[2] || '') + dir + raw;
      }
    }
    var m = /^([a-zA-Z][a-zA-Z0-9+.-]*:)?(?:\/\/([^\/?#]*))?([^?#]*)(\?[^#]*)?(#.*)?$/.exec(full) || [];
    this.protocol = m[1] || '';
    this.host = m[2] || '';
    var auth = this.host.lastIndexOf('@');
    if (auth >= 0) { this.username = this.host.slice(0, auth); this.host = this.host.slice(auth + 1); } else { this.username = ''; }
    var portMatch = /^(\[[^\]]*\]|[^:]*)(?::(\d*))?$/.exec(this.host) || [];
    this.hostname = portMatch[1] || '';
    this.port = portMatch[2] || '';
    this.pathname = m[3] || '/'; if (this.pathname.charAt(0) !== '/') this.pathname = '/' + this.pathname;
    this.search = m[4] || '';
    this.hash = m[5] || '';
    this.origin = (this.protocol === 'http:' || this.protocol === 'https:') ? (this.protocol + '//' + this.host) : 'null';
    this.searchParams = new RPURLSearchParams(this.search);
    this.href = this.toString();
  }
  RPURL.prototype.toString = function () {
    return this.protocol + (this.host ? '//' + this.host : '') + this.pathname + this.search + this.hash;
  };
  RPURL.createObjectURL = function () { return 'blob:rustpaper/' + Math.floor(Math.random() * 1e9); };
  RPURL.revokeObjectURL = function () {};
  RPURL.canParse = function (u) { try { new RPURL(u); return true; } catch (e) { return false; } };
  G.URL = RPURL;
  function RPBlob(parts, options) {
    var chunks = parts || [], text = '';
    for (var i = 0; i < chunks.length; i++) {
      var p = chunks[i];
      if (p === null || p === undefined) continue;
      if (typeof p === 'string') text += p;
      else if (p.data !== undefined) text += String(p.data);
      else text += String(p);
    }
    this.size = text.length;
    this.type = (options && options.type) ? String(options.type) : '';
    this.__text = text;
  }
  RPBlob.prototype.text = function () { return Promise.resolve(this.__text); };
  RPBlob.prototype.arrayBuffer = function () {
    var enc = new RPTextEncoder().encode(this.__text);
    return Promise.resolve(enc.buffer || enc);
  };
  G.Blob = RPBlob;
  function RPFileReader() { this.result = null; this.readyState = 0; this.onload = null; this.onerror = null; this.__listeners = {}; }
  RPFileReader.prototype.addEventListener = function (type, fn, options) { addListener(this, type, fn, options); };
  RPFileReader.prototype.removeEventListener = function (type, fn, options) { removeListener(this, type, fn, options); };
  RPFileReader.prototype.readAsText = function (blob) {
    var self = this;
    G.setTimeout(function () {
      self.result = blob && blob.__text !== undefined ? blob.__text : String(blob || '');
      self.readyState = 2;
      dispatchEventFull(self, new RPEvent('load', {}));
      dispatchEventFull(self, new RPEvent('loadend', {}));
    }, 0);
  };
  RPFileReader.prototype.readAsDataURL = function (blob) {
    var self = this;
    G.setTimeout(function () {
      var type = (blob && blob.type) || 'application/octet-stream';
      var enc = new RPTextEncoder().encode(blob && blob.__text !== undefined ? blob.__text : '');
      self.result = 'data:' + type + ';base64,' + bytesToBase64(enc);
      self.readyState = 2;
      dispatchEventFull(self, new RPEvent('load', {}));
      dispatchEventFull(self, new RPEvent('loadend', {}));
    }, 0);
  };
  RPFileReader.prototype.readAsArrayBuffer = function (blob) {
    var self = this;
    G.setTimeout(function () {
      var enc = new RPTextEncoder().encode(blob && blob.__text !== undefined ? blob.__text : '');
      self.result = enc.buffer || enc;
      self.readyState = 2;
      dispatchEventFull(self, new RPEvent('load', {}));
      dispatchEventFull(self, new RPEvent('loadend', {}));
    }, 0);
  };
  G.FileReader = RPFileReader;
  function RPObserver(cb) { this.__cb = typeof cb === 'function' ? cb : null; this.__targets = []; }
  RPObserver.prototype.observe = function (el) { if (el && this.__targets.indexOf(el) < 0) this.__targets.push(el); };
  RPObserver.prototype.unobserve = function (el) { var i = this.__targets.indexOf(el); if (i >= 0) this.__targets.splice(i, 1); };
  RPObserver.prototype.disconnect = function () { this.__targets = []; };
  RPObserver.prototype.takeRecords = function () { return []; };
  G.MutationObserver = RPObserver;
  G.WebKitMutationObserver = RPObserver;
  function RPResizeObserver(cb) {
    this.__cb = typeof cb === 'function' ? cb : null;
    this.__targets = [];
  }
  RPResizeObserver.prototype.observe = function (el) {
    if (!el || this.__targets.indexOf(el) >= 0) return;
    this.__targets.push(el);
    var self = this;
    G.setTimeout(function () {
      if (!self.__cb || self.__targets.indexOf(el) < 0) return;
      var r = el.getBoundingClientRect();
      try { self.__cb([{ target: el, contentRect: r, borderBoxSize: [{ inlineSize: r.width, blockSize: r.height }], contentBoxSize: [{ inlineSize: r.width, blockSize: r.height }] }], self); } catch (e) { logLine('error', 'ResizeObserver: ' + errText(e)); }
    }, 0);
  };
  RPResizeObserver.prototype.unobserve = function (el) { var i = this.__targets.indexOf(el); if (i >= 0) this.__targets.splice(i, 1); };
  RPResizeObserver.prototype.disconnect = function () { this.__targets = []; };
  G.ResizeObserver = RPResizeObserver;
  function RPIntersectionObserver(cb) { this.__cb = typeof cb === 'function' ? cb : null; this.__targets = []; }
  RPIntersectionObserver.prototype.observe = function (el) {
    if (!el) return;
    this.__targets.push(el);
    var self = this;
    G.setTimeout(function () {
      if (!self.__cb || self.__targets.indexOf(el) < 0) return;
      var r = el.getBoundingClientRect();
      try { self.__cb([{ target: el, isIntersecting: true, intersectionRatio: 1, boundingClientRect: r, intersectionRect: r, rootBounds: null, time: state.now }], self); } catch (e) { logLine('error', 'IntersectionObserver: ' + errText(e)); }
    }, 0);
  };
  RPIntersectionObserver.prototype.unobserve = function (el) { var i = this.__targets.indexOf(el); if (i >= 0) this.__targets.splice(i, 1); };
  RPIntersectionObserver.prototype.disconnect = function () { this.__targets = []; };
  RPIntersectionObserver.prototype.takeRecords = function () { return []; };
  G.IntersectionObserver = RPIntersectionObserver;
  G.PerformanceObserver = RPObserver;
  G.Worker = function () { throw new Error('Web Workers are not supported by the built-in engine'); };
  G.SharedWorker = G.Worker;
  G.WebSocket = function () { throw new Error('network access is disabled in RustPaper web wallpapers'); };
  G.EventSource = G.WebSocket;
  G.AudioContext = function () { throw new Error('Web Audio is not supported by the built-in engine'); };
  G.webkitAudioContext = G.AudioContext;
  G.crypto = {
    getRandomValues: function (arr) {
      for (var i = 0; i < arr.length; i++) arr[i] = Math.floor(Math.random() * 256);
      return arr;
    },
    randomUUID: function () {
      return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, function (c) {
        var r = Math.random() * 16 | 0;
        return (c === 'x' ? r : (r & 0x3 | 0x8)).toString(16);
      });
    }
  };
  G.isSecureContext = false;
  G.origin = 'null';
  G.chrome = undefined;

  function XMLHttpRequest() {
    this.readyState = 0; this.status = 0; this.statusText = ''; this.responseText = ''; this.response = '';
    this.responseType = ''; this.__listeners = {}; this.onreadystatechange = null; this.onerror = null; this.onload = null;
  }
  XMLHttpRequest.prototype.open = function (method, url) { this.__method = method; this.__url = url; };
  XMLHttpRequest.prototype.setRequestHeader = function () {};
  XMLHttpRequest.prototype.getAllResponseHeaders = function () { return ''; };
  XMLHttpRequest.prototype.getResponseHeader = function () { return null; };
  XMLHttpRequest.prototype.abort = function () {};
  XMLHttpRequest.prototype.addEventListener = function (type, fn, options) { addListener(this, type, fn, options); };
  XMLHttpRequest.prototype.removeEventListener = function (type, fn) { removeListener(this, type, fn); };
  XMLHttpRequest.prototype.send = function () {
    var xhr = this;
    warnOnce('xhr', 'XMLHttpRequest is not supported by the built-in engine');
    G.setTimeout(function () {
      xhr.readyState = 4; xhr.status = 0;
      invokeOn(xhr, new RPEvent('readystatechange', {}));
      invokeOn(xhr, new RPEvent('error', {}));
      invokeOn(xhr, new RPEvent('loadend', {}));
    }, 0);
  };
  G.XMLHttpRequest = XMLHttpRequest;

  // ------------------------------------------------------------------
  // Media elements (<video>, <audio>, new Audio())
  // ------------------------------------------------------------------
  function isMediaEl(el) {
    return !!(el && el.nodeType === 1 && (el.__tag === 'video' || el.__tag === 'audio'));
  }
  function ensureMedia(el) {
    if (el.__media) return el.__media;
    var st = {
      loaded: false, paused: true, ended: false, currentTime: 0, duration: 0,
      volume: 1, muted: el.hasAttribute('muted'), loop: el.hasAttribute('loop'),
      autoplay: el.hasAttribute('autoplay'), error: false, readyState: 0,
      width: 0, height: 0, kind: '', src: '', lastNow: state.now, lastTimeupdate: 0
    };
    el.__media = st;
    mediaEls[el.__id] = el;
    return st;
  }
  function mediaRequestFrame(el, ms) {
    var t = Math.round(ms);
    if (!isFinite(t) || t < 0) t = 0;
    if (el.__mediaFrameAt === t) return;
    el.__mediaFrameAt = t;
    rp({ op: 'mediaFrame', node: el.__id, t: t });
  }
  function mediaAdvance(now) {
    for (var id in mediaEls) {
      if (!Object.prototype.hasOwnProperty.call(mediaEls, id)) continue;
      var el = mediaEls[id];
      var st = el && el.__media;
      if (!st || !st.loaded || st.error) continue;
      if (st.paused) { st.lastNow = now; continue; }
      var dt = (now - st.lastNow) / 1000;
      if (!(dt > 0)) dt = 0;
      st.lastNow = now;
      if (st.duration <= 0) continue;
      var t = st.currentTime + dt;
      if (t >= st.duration) {
        if (st.loop) {
          t = t % st.duration;
          st.currentTime = t;
          st.lastTimeupdate = now;
          if (el.__tag !== 'audio') mediaRequestFrame(el, t * 1000);
          el.__mediaAudio('seek');
          dispatchEventFull(el, new RPEvent('timeupdate', {}));
          continue;
        }
        st.currentTime = st.duration;
        st.paused = true;
        st.ended = true;
        if (el.__tag !== 'audio') mediaRequestFrame(el, st.duration * 1000);
        el.__mediaAudio('stop');
        dispatchEventFull(el, new RPEvent('timeupdate', {}));
        dispatchEventFull(el, new RPEvent('ended', {}));
        continue;
      }
      st.currentTime = t;
      if (el.__tag !== 'audio') mediaRequestFrame(el, t * 1000);
      if (now - st.lastTimeupdate >= 250) {
        st.lastTimeupdate = now;
        dispatchEventFull(el, new RPEvent('timeupdate', {}));
      }
    }
  }
  function preloadMedia(node) {
    if (!node) return;
    if (node.nodeType === 1 && (node.__tag === 'video' || node.__tag === 'audio') && node.__attrs.src) {
      node.__mediaReload();
    }
    var kids = node.__children || [];
    for (var i = 0; i < kids.length; i++) preloadMedia(kids[i]);
  }
  elProto.__mediaAudio = function (action) {
    if (this.__tag !== 'video' && this.__tag !== 'audio') return;
    var st = ensureMedia(this);
    rp({
      op: 'mediaAudio', node: this.__id, action: action, src: st.src || '',
      volume: st.volume, muted: !!st.muted, t: Math.round((st.currentTime || 0) * 1000)
    });
  };
  elProto.__mediaReload = function () {
    var st = ensureMedia(this);
    var src = this.__attrs.src || '';
    var poster = this.__attrs.poster || '';
    st.loaded = false; st.error = false; st.ended = false; st.paused = true;
    st.currentTime = 0; st.duration = 0; st.readyState = 0; st.width = 0; st.height = 0;
    st.kind = ''; st.src = String(src); st.lastNow = state.now; st.lastTimeupdate = state.now;
    this.__mediaFrameAt = -1;
    if (!src) return;
    this.__mediaAudio('stop');
    var res = rp({ op: 'mediaLoad', node: this.__id, src: String(src), poster: String(poster) });
    if (res && res.ok) {
      st.loaded = true;
      st.width = res.w || 0; st.height = res.h || 0;
      st.duration = (res.duration || 0) / 1000;
      st.kind = res.kind || '';
      st.readyState = 2;
      st.lastNow = state.now;
      this.__mediaFrameAt = 0;
      if (st.autoplay) {
        var self = this;
        G.setTimeout(function () {
          if (self.__media && self.__media.autoplay && self.__media.paused) self.play();
        }, 0);
      }
    } else {
      st.error = true;
      st.readyState = 0;
      var self2 = this;
      G.setTimeout(function () { self2.dispatchEvent(new RPEvent('error', {})); }, 0);
    }
  };
  function RPAudio(src) {
    var el = doc.createElement('audio');
    if (src !== undefined && src !== null && String(src) !== '') el.setAttribute('src', String(src));
    return el;
  }
  G.Audio = RPAudio;

  G.getComputedStyle = function (el, pseudo) {
    var map = {};
    if (el && el.nodeType === 1 && el.__id) {
      var r = rp({ op: 'style', id: el.__id });
      if (r && typeof r === 'object') map = r;
    }
    var obj = {
      getPropertyValue: function (name) {
        var key = String(name).toLowerCase();
        return Object.prototype.hasOwnProperty.call(map, key) ? map[key] : '';
      }
    };
    for (var i = 0; i < STYLE_PROPS.length; i++) {
      (function (camel) {
        Object.defineProperty(obj, camel, {
          get: function () { return obj.getPropertyValue(STYLE_KEBAB[camel]); },
          enumerable: true, configurable: true
        });
      })(STYLE_PROPS[i]);
    }
    Object.defineProperty(obj, 'cssFloat', { get: function () { return obj.getPropertyValue('float'); }, enumerable: true, configurable: true });
    return obj;
  };

  function __rpInit(jsonStr) {
    var data = JSON.parse(jsonStr);
    state.width = data.w || 1280;
    state.height = data.h || 720;
    state.now = 0;
    G.__rpReducedMotion = !!data.reducedMotion;
    byId = {};
    canvases = {};
    lastHover = null;
    timers = {};
    mediaEls = {};
    rafQueue = [];
    var built = buildTree(data.html);
    var roots = [];
    if (built) {
      if (typeof built.length === 'number' && built.nodeType !== 1) {
        for (var bi = 0; bi < built.length; bi++) roots.push(built[bi]);
      } else {
        roots.push(built);
      }
    }
    htmlEl = null;
    for (var i = 0; i < roots.length; i++) {
      if (roots[i].nodeType === 1 && roots[i].__tag === 'html') { htmlEl = roots[i]; break; }
    }
    doc.__children = roots;
    for (var r = 0; r < roots.length; r++) { roots[r].__parent = null; }
    headEl = null; bodyEl = null;
    if (htmlEl) {
      for (var k = 0; k < htmlEl.__children.length; k++) {
        var c = htmlEl.__children[k];
        if (c.nodeType === 1 && c.__tag === 'head') headEl = c;
        if (c.nodeType === 1 && c.__tag === 'body') bodyEl = c;
      }
    }
    doc.documentElement = htmlEl;
    doc.head = headEl;
    doc.body = bodyEl;
    doc.title = data.title || '';
    doc.readyState = 'loading';
    doc.activeElement = bodyEl;
    // Scratch element for insertAdjacentHTML.
    var sid = rp({ op: 'create', tag: 'div' });
    doc.__scratch = new RPElement(sid, 'div', {});
    doc.__scratch.ownerDocument = doc;
    byId[sid] = doc.__scratch;
    // Preload images and media that are already in the document.
    preloadImages(doc);
    preloadMedia(doc);
  }
  function preloadImages(node) {
    if (!node) return;
    if (node.nodeType === 1 && node.__tag === 'img' && node.__attrs.src) node.__loadSrc(node.__attrs.src);
    var kids = node.__children || [];
    for (var i = 0; i < kids.length; i++) preloadImages(kids[i]);
  }

  function __rpFrame(t) {
    state.now = Number(t) || 0;
    var ids = [];
    for (var k in timers) { if (Object.prototype.hasOwnProperty.call(timers, k)) ids.push(k); }
    ids.sort(function (a, b) { return (timers[a] ? timers[a].due : 0) - (timers[b] ? timers[b].due : 0); });
    for (var i = 0; i < ids.length; i++) {
      var tm = timers[ids[i]];
      if (!tm || tm.due > state.now) continue;
      if (tm.interval > 0) tm.due = state.now + tm.interval;
      else delete timers[ids[i]];
      try {
        if (tm.fn) tm.fn.apply(G, tm.args);
        else { var r = (0, eval)(tm.code); }
      } catch (e) { logLine('error', 'timer callback: ' + errText(e)); }
    }
    var q = rafQueue;
    rafQueue = [];
    for (var j = 0; j < q.length; j++) {
      try { q[j].fn.call(G, state.now); }
      catch (e2) { logLine('error', 'requestAnimationFrame callback: ' + errText(e2)); }
    }
    mediaAdvance(state.now);
    var nextTimer = null;
    for (var k2 in timers) {
      if (Object.prototype.hasOwnProperty.call(timers, k2)) {
        var d = timers[k2].due;
        if (nextTimer === null || d < nextTimer) nextTimer = d;
      }
    }
    return JSON.stringify({ raf: rafQueue.length > 0, nextTimer: nextTimer });
  }

  function fireKeyEvent(type, data) {
    var ev = new RPEvent(type, { bubbles: true, key: data.key, code: data.code, keyCode: data.keyCode, which: data.keyCode, ctrlKey: data.ctrlKey, shiftKey: data.shiftKey, altKey: data.altKey, metaKey: data.metaKey });
    dispatchEventFull(doc, ev);
  }

  function __rpHostEvent(name, jsonStr) {
    var data = null;
    if (jsonStr) { try { data = JSON.parse(jsonStr); } catch (e) { data = null; } }
    if (name === 'domContentLoaded') {
      if (doc.readyState === 'loading') doc.readyState = 'interactive';
      dispatchEventFull(doc, new RPEvent('DOMContentLoaded', { bubbles: true }));
      try { if (typeof G.__rustpaperFlush === 'function') G.__rustpaperFlush(); } catch (e1) { logLine('error', 'bridge flush: ' + errText(e1)); }
      return;
    }
    if (name === 'load') {
      doc.readyState = 'complete';
      dispatchEventFull(G, new RPEvent('load', {}));
      try { if (typeof G.__rustpaperFlush === 'function') G.__rustpaperFlush(); } catch (e2) { logLine('error', 'bridge flush: ' + errText(e2)); }
      return;
    }
    if (name === 'resize') {
      if (data && data.w) state.width = data.w;
      if (data && data.h) state.height = data.h;
      dispatchEventFull(G, new RPEvent('resize', {}));
      try { if (typeof G.__rustpaperResize === 'function') G.__rustpaperResize(state.width, state.height); } catch (e3) { logLine('error', 'resize: ' + errText(e3)); }
      return;
    }
    if (name === 'audio') {
      try { if (typeof G.__rustpaperPushAudio === 'function' && data) G.__rustpaperPushAudio(data); } catch (e4) { logLine('error', 'audio bridge: ' + errText(e4)); }
      return;
    }
    if (name === 'reducedMotion') {
      G.__rpReducedMotion = !!(data && data.reduce);
      return;
    }
    if (name === 'userProps') {
      try { if (typeof G.__rustpaperApplyUserProperties === 'function' && data) G.__rustpaperApplyUserProperties(data); } catch (e5) { logLine('error', 'user properties: ' + errText(e5)); }
      return;
    }
    if (name === 'generalProps') {
      try { if (typeof G.__rustpaperApplyGeneralProperties === 'function' && data) G.__rustpaperApplyGeneralProperties(data); } catch (e6) { logLine('error', 'general properties: ' + errText(e6)); }
      return;
    }
    if (name === 'keydown' || name === 'keyup' || name === 'keypress') {
      fireKeyEvent(name, data || {});
      return;
    }
    // Pointer / mouse / wheel / touch events.
    var init = data || {};
    if (name === 'mouseleave' || name === 'pointerleave') {
      clearHover(init);
      dispatchEventFull(G, new RPEvent(name, init));
      return;
    }
    if (typeof init.x !== 'number' || typeof init.y !== 'number') {
      dispatchEventFull(G, new RPEvent(name, init));
      return;
    }
    init.bubbles = true;
    var evt = new RPEvent(name, init);
    evt.bubbles = true;
    var target = hitTargetAt(init.x, init.y);
    try {
      if (target && target.__id) {
        var tr = rp({ op: 'rect', id: target.__id });
        if (tr && tr.length === 4) { evt.offsetX = init.x - tr[0]; evt.offsetY = init.y - tr[1]; }
      }
    } catch (e8) {}
    if (name === 'mousemove' || name === 'pointermove') updateHover(target, init);
    dispatchEventFull(target, evt);
    // Host events for mousemove/click/etc. are dispatched on the hit-tested
    // element, or on window for events that have no target.
  }

  function hitTargetAt(x, y) {
    try {
      var hit = rp({ op: 'hit', x: x, y: y });
      if (hit && byId[hit]) return byId[hit];
    } catch (e) {}
    return bodyEl || doc;
  }
  function chainOf(node) {
    var c = [];
    var cur = node;
    while (cur) { c.push(cur); cur = cur.__parent; }
    if (c.length && node !== G && node !== doc) { c.push(doc); c.push(G); }
    return c;
  }
  function fireSimple(node, type, data, bubbles) {
    var e = new RPEvent(type, data || {});
    e.bubbles = !!bubbles;
    e.target = node; e.srcElement = node; e.currentTarget = node;
    e.__path = [node];
    if (invokeListeners(node, e, null)) return;
    invokeOnProp(node, e);
  }
  function dispatchHoverPair(node, type, data, bubbles) {
    var e = new RPEvent(type, data);
    e.bubbles = !!bubbles;
    if (bubbles) dispatchEventFull(node, e);
    else fireSimple(node, type, data, false);
  }
  function updateHover(target, data) {
    if (target === lastHover) return;
    var oldChain = chainOf(lastHover), newChain = chainOf(target);
    var i;
    for (i = 0; i < oldChain.length; i++) {
      if (newChain.indexOf(oldChain[i]) >= 0) break;
      fireSimple(oldChain[i], 'mouseleave', data, false);
      fireSimple(oldChain[i], 'pointerleave', data, false);
    }
    for (i = oldChain.length - 1; i >= 0; i--) {
      if (newChain.indexOf(oldChain[i]) >= 0) continue;
      dispatchHoverPair(oldChain[i], 'mouseout', { bubbles: true, clientX: data.x, clientY: data.y, relatedTarget: target }, true);
      dispatchHoverPair(oldChain[i], 'pointerout', { bubbles: true, clientX: data.x, clientY: data.y, relatedTarget: target }, true);
    }
    for (i = newChain.length - 1; i >= 0; i--) {
      if (oldChain.indexOf(newChain[i]) >= 0) continue;
      dispatchHoverPair(newChain[i], 'mouseover', { bubbles: true, clientX: data.x, clientY: data.y, relatedTarget: lastHover }, true);
      dispatchHoverPair(newChain[i], 'pointerover', { bubbles: true, clientX: data.x, clientY: data.y, relatedTarget: lastHover }, true);
    }
    for (i = newChain.length - 1; i >= 0; i--) {
      if (oldChain.indexOf(newChain[i]) >= 0) continue;
      fireSimple(newChain[i], 'mouseenter', data, false);
      fireSimple(newChain[i], 'pointerenter', data, false);
    }
    lastHover = target;
  }
  function clearHover(data) {
    if (!lastHover) return;
    var oldChain = chainOf(lastHover);
    for (var i = 0; i < oldChain.length; i++) {
      fireSimple(oldChain[i], 'mouseleave', data, false);
      fireSimple(oldChain[i], 'pointerleave', data, false);
    }
    dispatchHoverPair(oldChain[0], 'mouseout', { bubbles: true, clientX: data.x || 0, clientY: data.y || 0 }, true);
    lastHover = null;
  }

  G.__rpInit = __rpInit;
  G.__rpFrame = __rpFrame;
  G.__rpHostEvent = __rpHostEvent;

  return { init: __rpInit, frame: __rpFrame, hostEvent: __rpHostEvent };
})();
"##;
