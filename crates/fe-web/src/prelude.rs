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
  var doc = null, htmlEl = null, headEl = null, bodyEl = null;
  var timers = {};
  var nextTimerId = 1;
  var rafQueue = [];
  var nextRafId = 1;
  var warned = {};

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
    this.clientX = +(init.clientX || 0); this.clientY = +(init.clientY || 0);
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
  function CustomEvent(type, init) {
    RPEvent.call(this, type, init || {});
    if (init && init.detail !== undefined) this.detail = init.detail;
  }
  CustomEvent.prototype = Object.create(RPEvent.prototype);
  CustomEvent.prototype.constructor = CustomEvent;

  function addListener(target, type, fn, options) {
    if (!fn) return;
    if (typeof fn !== 'function' && typeof fn.handleEvent !== 'function') return;
    type = String(type);
    var arr = target.__listeners[type] || (target.__listeners[type] = []);
    for (var i = 0; i < arr.length; i++) { if (arr[i].fn === fn) return; }
    arr.push({ fn: fn, once: !!(options && options.once) });
  }
  function removeListener(target, type, fn) {
    var arr = target.__listeners[String(type)];
    if (!arr) return;
    for (var i = 0; i < arr.length; i++) { if (arr[i].fn === fn) { arr.splice(i, 1); return; } }
  }
  function invokeOn(node, evt) {
    var arr = node.__listeners && node.__listeners[evt.type];
    if (arr && arr.length) {
      var copy = arr.slice();
      for (var i = 0; i < copy.length; i++) {
        if (evt.__immediate) break;
        var l = copy[i];
        if (l.once) removeListener(node, evt.type, l.fn);
        try {
          if (typeof l.fn === 'function') l.fn.call(node, evt);
          else l.fn.handleEvent(evt);
        } catch (e) { logLine('error', 'event "' + evt.type + '": ' + errText(e)); }
      }
    }
    if (evt.__immediate) return;
    var h = null;
    try { h = node['on' + evt.type]; } catch (e1) { h = null; }
    if (typeof h === 'function') {
      try { if (h.call(node, evt) === false) evt.preventDefault(); } catch (e2) { logLine('error', 'on' + evt.type + ': ' + errText(e2)); }
    }
  }
  function dispatchEventFull(target, evt) {
    if (!evt) return true;
    if (!evt.__rpEvent) {
      var init = {};
      for (var k in evt) { if (Object.prototype.hasOwnProperty.call(evt, k)) init[k] = evt[k]; }
      if (evt.type === undefined) return true;
      evt = new RPEvent(evt.type, init);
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
    for (var i = 0; i < path.length; i++) {
      if (evt.__stopped && i > 0) break;
      evt.currentTarget = path[i];
      var imm = false;
      var before = evt.__immediate;
      invokeOn(path[i], evt);
      if (evt.__immediate && !before) { break; }
      imm = imm;
    }
    evt.currentTarget = target;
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
    }
    for (var a = 0; a < els.length; a++) {
      els[a].previousElementSibling = a > 0 ? els[a - 1] : null;
      els[a].nextElementSibling = a < els.length - 1 ? els[a + 1] : null;
    }
    el.childNodes = kids;
    el.children = els;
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
    this.clientWidth = 0; this.clientHeight = 0; this.clientTop = 0; this.clientLeft = 0;
    this.scrollWidth = 0; this.scrollHeight = 0; this.scrollTop = 0; this.scrollLeft = 0;
    this.offsetWidth = 0; this.offsetHeight = 0; this.offsetTop = 0; this.offsetLeft = 0;
    this.offsetParent = null;
    this.hidden = false;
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
    if (child.nodeType === 11) { // fragment
      var fkids = child.__children.slice();
      for (var fi = 0; fi < fkids.length; fi++) this.appendChild(fkids[fi]);
      child.__children = [];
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
    }
    if (this.__tag === 'img' && name === 'src') {
      this.__loadSrc(value);
    }
    if (this.__tag === 'img' && (name === 'width' || name === 'height') && this.__imgW) {
      // layout reads attributes directly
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
      this.complete = false;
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
    if (n.__tag === 'canvas' || n.__tag === 'br' || n.__tag === 'hr' || n.__tag === 'img' || n.__tag === 'input' || n.__tag === 'meta' || n.__tag === 'link') {
      if (n.__tag === 'canvas') return s + '</canvas>';
      if (n.__tag === 'img' || n.__tag === 'input' || n.__tag === 'br' || n.__tag === 'hr') return s;
    }
    for (var i = 0; i < n.__children.length; i++) s += serializeNode(n.__children[i]);
    return s + '</' + n.__tag + '>';
  }
  function setTextOf(el, v) {
    v = v === null || v === undefined ? '' : String(v);
    var newId = rp({ op: 'text', id: el.__id, text: v });
    for (var i = 0; i < el.__children.length; i++) detachWrapper(el.__children[i]);
    el.__children = [];
    if (newId) {
      var t = new RPText(newId, v);
      byId[newId] = t;
      t.__parent = el;
      el.__children.push(t);
    }
    syncChildren(el);
  }
  function setHTMLOf(el, v) {
    v = v === null || v === undefined ? '' : String(v);
    var trees = rp({ op: 'innerHTML', id: el.__id, html: v });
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
  elProto.__refreshBox = function () {
    var r = this.getBoundingClientRect();
    this.offsetWidth = Math.round(r.width); this.offsetHeight = Math.round(r.height);
    this.clientWidth = Math.round(r.width); this.clientHeight = Math.round(r.height);
    this.scrollWidth = Math.round(r.width); this.scrollHeight = Math.round(r.height);
    this.offsetLeft = Math.round(r.x); this.offsetTop = Math.round(r.y);
    this.firstChild = this.__children[0] || null;
    this.lastChild = this.__children[this.__children.length - 1] || null;
    this.firstElementChild = this.children[0] || null;
    this.lastElementChild = this.children[this.children.length - 1] || null;
  };

  // ---- events on elements ----
  elProto.addEventListener = function (type, fn, options) { addListener(this, type, fn, options); };
  elProto.removeEventListener = function (type, fn) { removeListener(this, type, fn); };
  elProto.dispatchEvent = function (evt) { return dispatchEventFull(this, evt); };
  elProto.click = function () { dispatchEventFull(this, new RPEvent('click', { bubbles: true, clientX: 0, clientY: 0, button: 0 })); };
  elProto.focus = function () {};
  elProto.blur = function () {};
  elProto.scrollIntoView = function () {};
  elProto.scrollTo = function () {};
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
    if (pos === 'beforeend') this.appendChild(t);
    else if (pos === 'afterbegin') this.insertBefore(t, this.__children[0] || null);
    else if (pos === 'beforebegin' && this.__parent) this.__parent.insertBefore(t, this);
    else if (pos === 'afterend' && this.__parent) this.__parent.insertBefore(t, this.nextSibling);
  };

  // ---- canvas ----
  elProto.getContext = function (type) {
    if (this.__tag !== 'canvas') return null;
    var t = String(type).toLowerCase();
    if (t !== '2d') {
      warnOnce('ctx:' + t, 'canvas context "' + type + '" is not supported by the built-in engine (only 2d)');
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
  defProp(elProto, 'volume', function () { return 1; }, function () {});
  defProp(elProto, 'currentTime', function () { return 0; }, function () {});
  defProp(elProto, 'loop', function () { return this.hasAttribute('loop'); }, function (v) { if (v) this.setAttribute('loop', ''); else this.removeAttribute('loop'); });
  defProp(elProto, 'autoplay', function () { return this.hasAttribute('autoplay'); }, function (v) { if (v) this.setAttribute('autoplay', ''); else this.removeAttribute('autoplay'); });
  defProp(elProto, 'muted', function () { return this.hasAttribute('muted'); }, function (v) { if (v) this.setAttribute('muted', ''); else this.removeAttribute('muted'); });
  defProp(elProto, 'paused', function () { return true; });
  elProto.play = function () { return Promise.resolve(); };
  elProto.pause = function () {};
  elProto.load = function () {};
  elProto.canPlayType = function () { return ''; };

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
    this.ownerDocument = null;
    this.textContent = String(text);
    this.length = this.data.length;
  }
  defProp(RPText.prototype, 'nodeValue', function () { return this.data; }, function (v) { this.data = String(v); rp({ op: 'textnode', id: this.__id, text: this.data }); });
  defProp(RPText.prototype, 'textContent', function () { return this.data; }, function (v) { this.data = String(v); rp({ op: 'textnode', id: this.__id, text: this.data }); });
  RPText.prototype.remove = function () { if (this.__parent) this.__parent.removeChild(this); else rp({ op: 'remove', id: this.__id }); };
  RPText.prototype.addEventListener = function () {};
  RPText.prototype.removeEventListener = function () {};
  RPText.prototype.cloneNode = function () { return doc.createTextNode(this.data); };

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
    this.__state = {
      fillStyle: '#000000', strokeStyle: '#000000', lineWidth: 1, lineCap: 'butt', lineJoin: 'miter',
      miterLimit: 10, globalAlpha: 1, font: '10px sans-serif', textAlign: 'start', textBaseline: 'alphabetic',
      globalCompositeOperation: 'source-over', lineDashOffset: 0, shadowBlur: 0, shadowColor: 'rgba(0, 0, 0, 0)',
      shadowOffsetX: 0, shadowOffsetY: 0, imageSmoothingEnabled: true, filter: 'none'
    };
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
  ['lineDashOffset', 'shadowBlur', 'shadowColor', 'shadowOffsetX', 'shadowOffsetY', 'imageSmoothingEnabled', 'filter'].forEach(function (name) {
    Object.defineProperty(ctxProto, name, {
      get: function () { return this.__state[name]; },
      set: function (v) { this.__state[name] = v; },
      enumerable: true, configurable: true
    });
  });

  ['save', 'restore', 'beginPath', 'closePath', 'fill', 'stroke', 'clip',
    'moveTo', 'lineTo', 'quadraticCurveTo', 'bezierCurveTo', 'rect', 'roundRect', 'arc', 'arcTo', 'ellipse',
    'translate', 'scale', 'rotate', 'transform', 'setTransform', 'resetTransform',
    'fillRect', 'strokeRect', 'clearRect', 'fillText', 'strokeText', 'putImageData'
  ].forEach(function (m) {
    ctxProto[m] = function () { return this.__op(m, Array.prototype.slice.call(arguments)); };
  });
  ctxProto.getTransform = function () {
    var r = this.__op('getTransform', []);
    if (!r || r.length < 6) return { a: 1, b: 0, c: 0, d: 1, e: 0, f: 0 };
    return { a: r[0], b: r[1], c: r[2], d: r[3], e: r[4], f: r[5] };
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
  ctxProto.createPattern = function () {
    warnOnce('pattern', 'createPattern is not supported by the built-in engine');
    return null;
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
  ctxProto.getImageData = function (sx, sy, sw, sh) {
    var r = this.__op('getImageData', [sx, sy, sw, sh]);
    if (!r || !r.data) return { width: 0, height: 0, data: new Uint8ClampedArray(0) };
    return { width: r.w, height: r.h, data: new Uint8ClampedArray(r.data) };
  };
  ctxProto.createImageData = function (w, h) {
    if (w && typeof w === 'object') { h = w.height; w = w.width; }
    w = Math.max(0, w | 0); h = Math.max(0, h | 0);
    return { width: w, height: h, data: new Uint8ClampedArray(w * h * 4) };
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
    var fresh = new RPCanvasRenderingContext2D(this.__canvas, this.__node, this.canvas);
    this.__state = fresh.__state;
    this.__op('resetTransform', []);
  };
  ctxProto.drawFocusIfNeeded = function () {};
  ctxProto.addEventListener = function (type, fn, options) { addListener(this, type, fn, options); };
  ctxProto.removeEventListener = function (type, fn) { removeListener(this, type, fn); };
  ctxProto.canvas = null;

  function OffscreenCanvas(w, h) {
    this.width = w === undefined ? 300 : w;
    this.height = h === undefined ? 150 : h;
    this.__canvasId = 0;
    this.__ctx = null;
  }
  OffscreenCanvas.prototype.getContext = function (type) {
    if (String(type).toLowerCase() !== '2d') {
      warnOnce('offscreen:' + type, 'OffscreenCanvas context "' + type + '" is not supported (only 2d)');
      return null;
    }
    if (!this.__canvasId) {
      this.__canvasId = rp({ op: 'cvcreate', id: 0 });
      if (!this.__canvasId) return null;
      rp({ op: 'cvresize', id: this.__canvasId, w: Math.max(1, this.width | 0), h: Math.max(1, this.height | 0) });
      canvases[this.__canvasId] = { node: 0, el: this };
    }
    if (!this.__ctx) this.__ctx = new RPCanvasRenderingContext2D(this.__canvasId, 0, this);
    return this.__ctx;
  };
  OffscreenCanvas.prototype.convertToBlob = function () { return Promise.resolve(null); };
  OffscreenCanvas.prototype.transferToImageBitmap = function () { warnOnce('bitmap', 'ImageBitmap is not supported'); return null; };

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
        img.complete = false;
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
      var el = new RPElement(id, lower, {});
      el.ownerDocument = doc;
      byId[id] = el;
      return el;
    },
    createElementNS: function (ns, tag) { return doc.createElement(tag); },
    createTextNode: function (text) {
      var id = rp({ op: 'createText', text: String(text) });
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
        appendChild: function (c) { if (c.__parent) c.__parent.removeChild(c); this.__children.push(c); c.__parent = null; this.childNodes = this.__children; return c; },
        removeChild: function (c) { var i = this.__children.indexOf(c); if (i >= 0) this.__children.splice(i, 1); return c; },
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
      if (/prefers-color-scheme\s*:\s*dark/.test(query)) mql.matches = false;
      if (/prefers-reduced-motion\s*:\s*reduce/.test(query)) mql.matches = false;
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
  G.structuredClone = function (v) { return JSON.parse(JSON.stringify(v)); };
  G.atob = function (s) { return ''; };
  G.btoa = function (s) { return ''; };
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

  function RPAudio(src) {
    this.__listeners = {};
    this.src = src || '';
    this.currentTime = 0; this.duration = 0; this.volume = 1; this.muted = false;
    this.loop = false; this.autoplay = false; this.paused = true; this.ended = false; this.readyState = 0;
  }
  RPAudio.prototype.play = function () {
    warnOnce('audio', 'HTMLAudioElement is not supported by the built-in engine');
    return Promise.resolve();
  };
  RPAudio.prototype.pause = function () {};
  RPAudio.prototype.load = function () {};
  RPAudio.prototype.addEventListener = function () {};
  RPAudio.prototype.removeEventListener = function () {};
  RPAudio.prototype.cloneNode = function () { return new RPAudio(this.src); };
  G.Audio = RPAudio;

  G.getComputedStyle = function (el, pseudo) {
    var obj = {};
    var fallbackDisplay = function (e) {
      if (!e || e.nodeType !== 1) return '';
      if (e.__tag === 'canvas' || e.__tag === 'img' || e.__tag === 'span' || e.__tag === 'a') return 'inline-block';
      return 'block';
    };
    obj.getPropertyValue = function (name) {
      if (!el || !el.__style) return '';
      var kebab = String(name).replace(/[A-Z]/g, function (m) { return '-' + m.toLowerCase(); });
      var v = el.__style.getPropertyValue(kebab);
      if (v) return v;
      if (kebab === 'display') return fallbackDisplay(el);
      return '';
    };
    ['display', 'position', 'width', 'height', 'color', 'backgroundColor', 'fontSize', 'opacity', 'transform', 'visibility', 'overflow', 'top', 'left', 'margin', 'padding'].forEach(function (p) {
      Object.defineProperty(obj, p, { get: function () { return obj.getPropertyValue(p); }, enumerable: true });
    });
    return obj;
  };

  function __rpInit(jsonStr) {
    var data = JSON.parse(jsonStr);
    state.width = data.w || 1280;
    state.height = data.h || 720;
    state.now = 0;
    byId = {};
    canvases = {};
    var roots = buildTree(data.html) || [];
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
    // Preload images that are already in the document.
    preloadImages(doc);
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
    init.bubbles = true;
    var evt = new RPEvent(name, init);
    evt.bubbles = true;
    var target = null;
    if (typeof init.x === 'number' && typeof init.y === 'number' && name !== 'mouseleave') {
      try {
        var hit = rp({ op: 'hit', x: init.x, y: init.y });
        if (hit) target = byId[hit] || null;
      } catch (e7) { target = null; }
      if (!target) target = bodyEl || doc;
      dispatchEventFull(target, evt);
    } else {
      dispatchEventFull(G, evt);
    }
    // Host events for mousemove/click/etc. are dispatched on the hit-tested
    // element, or on window for events that have no target.
  }

  G.__rpInit = __rpInit;
  G.__rpFrame = __rpFrame;
  G.__rpHostEvent = __rpHostEvent;

  return { init: __rpInit, frame: __rpFrame, hostEvent: __rpHostEvent };
})();
"##;
