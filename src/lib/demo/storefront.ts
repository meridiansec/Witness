// The storefront's pages and static assets, as the browser received them.

import { bytesFromBase64 } from "$lib/base64-bytes";

import {
  ANALYTICS_HOST,
  API_ORIGIN,
  FONTS_HOST,
  MAPS_PUBLIC_KEY,
  STATIC_ORIGIN,
  type Story,
} from "./story";

export const BUNDLE_NAME = "app.4f2a1c.js";
export const BUNDLE_PATH = `/assets/${BUNDLE_NAME}`;
export const STYLESHEET_PATH = "/assets/app.4f2a1c.css";
export const SOURCE_MAP_NAME = `${BUNDLE_NAME}.map`;
export const LOGO_PATH = "/img/logo.png";
export const FONT_STYLESHEET_URL = `https://${FONTS_HOST}/css2?family=Inter:wght@400;600&display=swap`;

/** A one-pixel transparent PNG; enough for an image row without bloating the project. */
export const PIXEL_PNG = bytesFromBase64(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
);

function shell(title: string, page: string, main: string, signedIn: boolean): string {
  const account = signedIn
    ? '<a href="/account/orders">Orders</a> <a href="/account">Account</a>'
    : '<a href="/login">Sign in</a>';
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title} | Harbor Market</title>
<link rel="preconnect" href="https://${FONTS_HOST}">
<link rel="stylesheet" href="${FONT_STYLESHEET_URL.replaceAll("&", "&amp;")}">
<link rel="stylesheet" href="${STATIC_ORIGIN}${STYLESHEET_PATH}">
</head>
<body>
<header class="site-header">
<a class="brand" href="/"><img src="${STATIC_ORIGIN}${LOGO_PATH}" alt="Harbor Market" width="140" height="32"></a>
<nav><a href="/products?category=kitchen">Kitchen</a> <a href="/products?category=outdoor">Outdoor</a> <a href="/cart">Cart</a> ${account}</nav>
</header>
<main id="app" data-page="${page}">
${main}
</main>
<script src="${STATIC_ORIGIN}${BUNDLE_PATH}" defer></script>
</body>
</html>
`;
}

export function landingPage(): string {
  return shell(
    "Goods for home and shore",
    "home",
    `<section class="hero">
<h1>Goods for home and shore</h1>
<p>Kitchenware and outdoor kit, made to last.</p>
<a class="button" href="/products?category=kitchen">Shop kitchen</a>
</section>
<section id="featured" aria-label="Featured products"></section>`,
    false,
  );
}

export function loginPage(story: Story): string {
  return shell(
    "Sign in",
    "login",
    `<h1>Sign in</h1>
<form id="login-form" method="post" action="/login" autocomplete="on">
<input type="hidden" name="csrf_token" value="${story.csrfToken}">
<label>Email <input type="email" name="email" autocomplete="username" required></label>
<label>Password <input type="password" name="password" autocomplete="current-password" required></label>
<button type="submit">Sign in</button>
</form>
<p><a href="/password/reset">Forgot your password?</a></p>`,
    false,
  );
}

export function categoryPage(category: string): string {
  const label = category === "kitchen" ? "Kitchen" : "Outdoor";
  return shell(
    label,
    "category",
    `<h1>${label}</h1>
<form id="product-filter" method="get" action="/products">
<input type="hidden" name="category" value="${category}">
<label>Sort <select name="sort"><option value="">Featured</option><option value="price_asc">Price, low to high</option></select></label>
</form>
<section id="product-grid" data-category="${category}" aria-live="polite"></section>`,
    true,
  );
}

export function cartPage(): string {
  return shell(
    "Your cart",
    "cart",
    `<h1>Your cart</h1>
<section id="cart-lines" aria-live="polite"></section>
<a class="button" href="/checkout">Checkout</a>`,
    true,
  );
}

export function checkoutPage(): string {
  return shell(
    "Checkout",
    "checkout",
    `<h1>Checkout</h1>
<section id="checkout-address"></section>
<section id="checkout-shipping"></section>
<div id="store-map" data-provider="maps" hidden></div>
<button id="place-order" type="button">Place order</button>`,
    true,
  );
}

export function ordersPage(): string {
  return shell(
    "Your orders",
    "orders",
    `<h1>Your orders</h1>
<section id="order-list" aria-live="polite"></section>
<section id="order-detail" aria-live="polite"></section>`,
    true,
  );
}

export function accountPage(story: Story): string {
  return shell(
    "Your account",
    "account",
    `<h1>Your account</h1>
<form id="profile-form" method="post" action="/account">
<input type="hidden" name="csrf_token" value="${story.csrfToken}">
<label>Display name <input type="text" name="name" autocomplete="name" required></label>
<label>Phone <input type="tel" name="phone" autocomplete="tel"></label>
<label><input type="checkbox" name="marketing_opt_in"> Send me offers</label>
<button type="submit">Save changes</button>
</form>
<form id="avatar-form" method="post" action="/account/avatar" enctype="multipart/form-data">
<input type="hidden" name="csrf_token" value="${story.csrfToken}">
<label>Profile photo <input type="file" name="avatar" accept="image/png,image/jpeg"></label>
<button type="submit">Upload photo</button>
</form>`,
    true,
  );
}

export const STYLESHEET = `:root{--ink:#16242f;--sea:#1f6f8b;--sand:#f6f1e7;--line:#d9d2c3}
*{box-sizing:border-box}
body{margin:0;font:16px/1.5 Inter,system-ui,sans-serif;color:var(--ink);background:var(--sand)}
.site-header{display:flex;align-items:center;justify-content:space-between;padding:12px 24px;border-bottom:1px solid var(--line);background:#fff}
.site-header nav a{margin-left:16px;color:var(--ink);text-decoration:none}
main{max-width:1080px;margin:0 auto;padding:24px}
.hero{padding:48px 0}
.button{display:inline-block;padding:10px 18px;border-radius:4px;background:var(--sea);color:#fff;text-decoration:none}
form label{display:block;margin:12px 0}
input,select,button{font:inherit}
#product-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(220px,1fr));gap:16px}
.product-card{padding:12px;border:1px solid var(--line);border-radius:4px;background:#fff}
`;

export const FONT_STYLESHEET = `/* latin */
@font-face {
  font-family: 'Inter';
  font-style: normal;
  font-weight: 400;
  font-display: swap;
  src: url(https://${FONTS_HOST}/s/inter/v13/inter-latin-400.woff2) format('woff2');
}
/* latin */
@font-face {
  font-family: 'Inter';
  font-style: normal;
  font-weight: 600;
  font-display: swap;
  src: url(https://${FONTS_HOST}/s/inter/v13/inter-latin-600.woff2) format('woff2');
}
`;

/**
 * The storefront bundle. It is short for a production build but reads like one: a
 * config object, a fetch wrapper, one client method per API endpoint and a source
 * map comment. JScout's seeded findings quote this text.
 */
export const BUNDLE = `/*! Harbor Market storefront, build 4f2a1c */
(()=>{"use strict";const e={apiBase:"${API_ORIGIN}/v1",assetBase:"${STATIC_ORIGIN}",mapsApiKey:"${MAPS_PUBLIC_KEY}",analyticsUrl:"https://${ANALYTICS_HOST}/collect",currency:"GBP"};
const t=()=>sessionStorage.getItem("hm_token"),n=e=>e?sessionStorage.setItem("hm_token",e):sessionStorage.removeItem("hm_token");
async function r(o,s={}){const a={Accept:"application/json",...s.headers},i=t();i&&(a.Authorization="Bearer "+i);s.body&&!(s.body instanceof FormData)&&(a["Content-Type"]="application/json");const c=await fetch(e.apiBase+o,{...s,headers:a,credentials:"include"});if(401===c.status&&"/auth/login"!==o){n(null);location.assign("/login");throw new Error("unauthorized")}if(429===c.status){const e=Number(c.headers.get("Retry-After"))||30;throw Object.assign(new Error("rate_limited"),{retryAfter:e})}const l=204===c.status?null:await c.json();if(!c.ok)throw Object.assign(new Error(l?.error?.code||"request_failed"),{status:c.status});return l}
const o={login:(e,t,n)=>r("/auth/login",{method:"POST",body:JSON.stringify({email:e,password:t,csrfToken:n})}),me:()=>r("/me"),updateMe:e=>r("/me",{method:"PATCH",body:JSON.stringify(e)}),addresses:()=>r("/me/addresses"),uploadAvatar:e=>{const t=new FormData;t.append("avatar",e,e.name);return r("/me/avatar",{method:"POST",body:t})},products:(e,t)=>r("/products?category="+encodeURIComponent(e)+(t?"&sort="+t:"")),product:e=>r("/products/"+e),reviews:e=>r("/products/"+e+"/reviews"),suggest:e=>r("/search/suggest?q="+encodeURIComponent(e)),addToCart:(e,t)=>r("/cart/items",{method:"POST",body:JSON.stringify({productId:e,quantity:t})}),removeFromCart:e=>r("/cart/items/"+e,{method:"DELETE"}),cart:()=>r("/cart"),applyCoupon:e=>r("/cart/coupon",{method:"POST",body:JSON.stringify({code:e})}),shippingRates:e=>r("/shipping/rates?postalCode="+encodeURIComponent(e)),checkout:e=>r("/checkout",{method:"POST",body:JSON.stringify(e)}),orders:()=>r("/orders"),order:e=>r("/orders/"+e)};
const s=(t,n={})=>navigator.sendBeacon(e.analyticsUrl,JSON.stringify({event:t,page:location.pathname,...n})),a=e=>new Intl.NumberFormat("en-GB",{style:"currency",currency:"GBP"}).format(e/100);
const i={home:async()=>{const e=await o.products("featured");document.getElementById("featured").replaceChildren(...e.items.map(c))},login:()=>{const e=document.getElementById("login-form");e.addEventListener("submit",async t=>{t.preventDefault();const r=new FormData(e),s=await o.login(r.get("email"),r.get("password"),r.get("csrf_token"));n(s.token);location.assign("/")})},category:async()=>{const e=new URLSearchParams(location.search),t=await o.products(e.get("category"),e.get("sort"));document.getElementById("product-grid").replaceChildren(...t.items.map(c))},orders:async()=>{const e=await o.orders(),t=document.getElementById("order-list");for(const n of e.items){const e=document.createElement("button");e.textContent="Order "+n.id+" - "+a(n.total);e.addEventListener("click",async()=>l(await o.order(n.id)));t.append(e)}}};
function c(e){const t=document.createElement("article");t.className="product-card";const n=document.createElement("h2");n.textContent=e.name;const r=document.createElement("p");r.textContent=a(e.unitPrice);t.append(n,r);return t}
function l(e){const t=document.getElementById("order-detail"),n=document.createElement("pre");n.textContent=[e.customer.name,e.shippingAddress.line1,e.shippingAddress.city,a(e.total)].join("\\n");t.replaceChildren(n)}
document.addEventListener("DOMContentLoaded",()=>{const e=document.getElementById("app").dataset.page;s("pageview");i[e]?.()})})();
//# sourceMappingURL=${SOURCE_MAP_NAME}
`;
