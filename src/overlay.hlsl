// All overlay visuals. Colours are premultiplied; an additive glow is colour with little or no alpha.
cbuffer C : register(b0) {
    float2 size; float time; float s;   // surface size in px, seconds, px per logical unit
    float4 a, b, c, d, e;
};
Texture2D<float> Logo : register(t0);
Texture2D Back : register(t1);
SamplerState S : register(s0);

struct V { float4 p : SV_Position; };
V vs(uint i : SV_VertexID) {
    float2 u = float2((i << 1) & 2, i & 2);
    V o; o.p = float4(u * float2(2, -2) + float2(-1, 1), 0, 1); return o;
}

float rr(float2 p, float2 h, float r) {
    float2 q = abs(p) - h + r;
    return length(max(q, 0)) + min(max(q.x, q.y), 0) - r;
}
float4 over(float4 dst, float4 src) { return src + dst * (1 - src.a); }
float4 pm(float3 col, float al) { return float4(col * al, al); }
float cov(float dist) { return saturate(0.5 - dist); }
float smin(float x, float y, float k) { float h = saturate(0.5 + 0.5 * (y - x) / k); return lerp(y, x, h) - k * h * (1 - h); }
float hash(float2 p) { return frac(sin(dot(p, float2(12.9898, 78.233))) * 43758.5453); }

static const float2 TAP[12] = {
    float2(-0.33, -0.94), float2(0.45, -0.77), float2(0.94, -0.21), float2(-0.88, -0.37),
    float2(-0.05, -0.38), float2(0.44, 0.06), float2(-0.45, 0.11), float2(0.89, 0.40),
    float2(-0.90, 0.42), float2(0.06, 0.47), float2(0.42, 0.86), float2(-0.42, 0.86) };

float3 frosted(float2 px, float radius) {
    float3 col = 0;
    [unroll] for (int k = 0; k < 12; k++) col += Back.SampleLevel(S, (px + TAP[k] * radius) / size, 3.2).rgb;
    return col / 12;
}

float logo(float2 u) {
    // The stored field ends at 2 units. Past that, keep counting distance instead of smearing its edge outward.
    float2 k = clamp(u, -1.95, 1.95);
    return Logo.SampleLevel(S, k * 0.25 + 0.5, 0) * 4 - 2 + length(u - k);
}

// a = pill (cx, cy, half w, half h)   b = spark (cx, cy, radius, rotation)
// c = (alpha, glow, activity, backdrop valid)   d = (mic level, typing bar, corner radius, spark alpha)
float4 ps_hud(V i) : SV_Target {
    float2 p = i.p.xy;
    float4 o = 0;

    // ---- pill -------------------------------------------------------------------------------
    float dp = rr(p - a.xy, a.zw, d.z);
    float2 n = normalize(float2(ddx(dp), ddy(dp)) + 1e-5);
    float ds = rr(p - a.xy - float2(0, 4 * s), a.zw, d.z);
    float shadow = 0.20 * exp(-pow(max(ds, 0) / (11 * s), 1.2)) + 0.12 * exp(-max(ds, 0) / (2.5 * s));
    o = over(o, pm(lerp(float3(0.22, 0.08, 0.03), float3(0.04, 0.03, 0.03), d.y), shadow * lerp(1.0, 0.55, d.y) * (1 - cov(dp))));

    float2 q = p - b.xy;
    float near = exp(-dot(q, q) / (b.z * b.z * 2.3));
    if (dp < 1) {
        float edge = smoothstep(-9 * s, 0, dp);
        float3 body;
        float al;
        if (c.w > 0.5) {
            float3 bg = frosted(p - n * edge * edge * 16 * s, 13 * s);
            float lum = dot(bg, float3(0.3, 0.59, 0.11));
            bg = lerp(lum.xxx, bg, 1.35);
            body = lerp(bg, lerp(float3(1.0, 0.975, 0.955), float3(1.0, 0.993, 0.986), d.y), lerp(lerp(0.78, 0.54, lum), 0.90, d.y));
            al = 1;
        } else { body = float3(1.0, 0.965, 0.935); al = 0.86; }
        body = lerp(body, float3(1.0, 0.70, 0.48), near * lerp(0.62, 0.12, d.y) * d.w);
        float up = saturate(-n.y), down = saturate(n.y);
        float rim = exp(-abs(dp + 0.9 * s) / (0.75 * s));
        body += rim * (0.42 * up + 0.16 * down + 0.10);
        o = over(o, pm(saturate(body), cov(dp) * al));
    }

    // ---- spark ------------------------------------------------------------------------------
    float lvl = d.x;
    float ca = cos(b.w), sa = sin(b.w);
    float2 u = mul(float2x2(ca, sa, -sa, ca), q) / b.z;
    float L = logo(u);
    float ang = atan2(u.y, u.x);
    float wave = 0.5 + 0.5 * sin(ang * 2 - time * 5.0);
    float puff = 0.165 + 0.03 * lvl + 0.012 * c.z * wave;
    float D = smin(L - puff, length(u) - 0.70 - 0.05 * lvl, 0.20);
    float px = b.z;                                   // unit -> pixels
    float A = d.w;

    float outside = max(D, 0);
    float halo = 0.62 * exp(-outside * 7.5) + 0.36 * exp(-outside * 2.7) ;
    halo *= smoothstep(1.55, 0.2, outside) * smoothstep(2.25, 1.25, length(u)) * c.y;
    float4 g = float4(float3(1.0, 0.40, 0.13) * halo, halo * 0.55) * A * (1 - cov(D * px));
    o = float4(o.rgb * (1 - g.a), o.a * (1 - g.a)) + g;

    float dsh = smin(logo(u - float2(ca * 0 + sa * 0.10, ca * 0.10)) - puff, length(u - float2(sa * 0.10, ca * 0.10)) - 0.70, 0.20);
    o = over(o, pm(float3(0.35, 0.10, 0.02), 0.26 * exp(-max(dsh, 0) * 9) * (1 - cov(D * px)) * A));

    if (D * px < 1) {
        // pale glass shell, saturated ember inside: the same recipe as frosted flower icons
        float v = saturate(q.y / b.z * 0.5 + 0.5);
        float2 k = q / b.z;
        float3 shell = lerp(float3(1.0, 0.925, 0.855), float3(1.0, 0.80, 0.665), v);
        float3 ember = lerp(float3(1.0, 0.600, 0.245), float3(0.925, 0.285, 0.055), smoothstep(0.08, 0.90, v));
        ember = lerp(ember, float3(1.0, 0.735, 0.36), 0.75 * exp(-dot(k - float2(-0.16, -0.34), k - float2(-0.16, -0.34)) * 5.5));
        float bleed = exp(-max(L, 0) * 10.5);                 // light soaking into the glass
        float3 col = lerp(shell, ember, saturate(bleed * 0.86));
        float3 mark = ember * lerp(1.0, 0.90, v) + c.z * 0.16 * wave * float3(1.0, 0.72, 0.38) + lvl * 0.12;
        mark += 0.20 * float3(1, 0.85, 0.6) * exp(-dot(k, k) * 7);
        col = lerp(col, mark, cov(L * px));
        float hair = exp(-abs(D * px + 0.85 * s) / (0.6 * s));
        col = lerp(col, float3(1.0, 0.985, 0.965), hair * lerp(0.95, 0.45, v));
        o = over(o, pm(saturate(col), cov(D * px) * A * lerp(0.94, 1.0, bleed)));
    }
    o += (hash(p) - 0.5) / 255.0 * o.a;
    return saturate(o) * c.x;
}

float arrow(float2 p) {
    static const float2 v[4] = { float2(0, 0), float2(2.11, 0.74), float2(1.11, 1.18), float2(0.68, 2.22) };
    float dist = dot(p - v[0], p - v[0]); float sg = 1;
    [unroll] for (int k = 0, j = 3; k < 4; j = k, k++) {
        float2 ed = v[j] - v[k], w = p - v[k];
        float2 bb = w - ed * saturate(dot(w, ed) / dot(ed, ed));
        dist = min(dist, dot(bb, bb));
        bool3 cc = bool3(p.y >= v[k].y, p.y < v[j].y, ed.x * w.y > ed.y * w.x);
        if (all(cc) || all(!cc)) sg = -sg;
    }
    return sg * sqrt(dist);
}

// a = (tip x, tip y, unit px, lean)   b = (glow, press, ring 0..1, alpha)   c = (velocity xy px, activity, -)
float4 ps_cursor(V i) : SV_Target {
    float2 p = i.p.xy; float4 o = 0;
    float unit = a.z * (1 - 0.10 * b.y);
    float cl = cos(a.w), sl = sin(a.w);
    float2x2 rot = float2x2(cl, sl, -sl, cl);
    float2 w = p - a.xy;
    float D = (arrow(mul(rot, w) / unit - 0.44) - 0.62) * unit;
    float rim = e.w * s;                              // d = body rgb, glow   e = edge rgb, edge width

    float od = max(D - rim, 0);
    float halo = d.w * exp(-od * od / (2 * pow(4.4 * s, 2))) * b.x;
    o = over(o, float4(float3(1.0, 0.45, 0.17) * halo, halo * 0.7));

    float ring = b.z;
    if (ring > 0 && ring < 1) {
        float r = lerp(2.0, 9.5, 1 - pow(1 - ring, 3)) * s;
        float dr = abs(length(w) - r) - 0.75 * s;
        o = over(o, pm(float3(1.0, 0.96, 0.92), cov(dr) * pow(1 - ring, 1.3)));
    }
    float sh = (arrow(mul(rot, w - float2(0, 1.1 * s)) / unit - 0.44) - 0.62) * unit - rim;
    o = over(o, pm(float3(0.10, 0.04, 0.02), 0.26 * exp(-max(sh, 0) / (1.7 * s)) * (1 - cov(D - rim))));
    o = over(o, pm(e.rgb, cov(D - rim)));
    o = over(o, pm(d.rgb, cov(D)));
    return saturate(o) * b.w;
}

// a = card (cx, cy, half w, half h)   b = (alpha, close alpha, close x, close y)   c = (rgb, corner radius)
float4 ps_note(V i) : SV_Target {
    float2 p = i.p.xy; float4 o = 0;
    float D = rr(p - a.xy, a.zw, c.w);
    float d1 = max(rr(p - a.xy - float2(0, 5 * s), a.zw, c.w), 0), d2 = max(rr(p - a.xy - float2(0, 1 * s), a.zw, c.w), 0);
    float sh = 0.17 * exp(-pow(d1 / (13 * s), 1.35)) + 0.13 * exp(-d2 / (2.0 * s));
    o = pm(float3(0.05, 0.03, 0.02), sh * (1 - cov(D)));
    float3 col = c.rgb + 0.02 * exp(-abs(D + s) / s);
    o = over(o, pm(saturate(col), cov(D) * 0.965));
    float x = b.y;
    if (x > 0.001) {
        float2 q = p - b.zw; float r = 8.5 * s, dc = length(q) - r;
        o = over(o, pm(0, 0.20 * exp(-max(dc, 0) / (2.5 * s)) * (1 - cov(dc)) * x));
        o = over(o, pm(float3(0.985, 0.98, 0.975), cov(dc) * x));
        float2 k = abs(float2(q.x + q.y, q.x - q.y) * 0.7071);
        float cross = min(max(k.x - 3.6 * s, k.y - 0.75 * s), max(k.y - 3.6 * s, k.x - 0.75 * s));
        o = over(o, pm(float3(0.22, 0.19, 0.18), cov(cross) * x));
    }
    return o * b.x;
}

// a = ellipse (cx, cy, rx, ry)   b = (drawn 0..1, alpha, seed, -): a marker loop drawn around something
float4 ps_loop(V i) : SV_Target {
    float2 p = i.p.xy - a.xy; float4 o = 0;
    float start = -2.2, turn = 6.2831853 * 1.09;
    float th = atan2(p.y / a.w, p.x / a.z) - start;
    th = th - 6.2831853 * floor(th / 6.2831853);
    float best = 1e5;
    [unroll] for (int k = 0; k < 2; k++) {
        float t = th + k * 6.2831853;
        float f = t / turn;
        if (f <= b.x) {
            float wob = 1 + 0.030 * sin(t * 1.0 + b.z) + 0.018 * sin(t * 2.0 + b.z * 2.3) - 0.055 * (f - 0.5);
            float2 q = p / (a.zw * wob);
            float l = length(q);
            float2 gr = q / max(l, 1e-4) / (a.zw * wob);
            float dist = abs(l - 1) / max(length(gr), 1e-5);
            float thick = (1.75 + 0.55 * sin(t * 1.3 + b.z)) * s * smoothstep(0, 0.03, f) * lerp(0.55, 1, smoothstep(1.0, 0.86, f));
            best = min(best, dist - thick);
        }
    }
    float halo = exp(-max(best, 0) / (5.5 * s)) * 0.50;
    o = float4(float3(1.0, 0.42, 0.14) * halo, halo * 0.45);
    o = over(o, pm(float3(1.0, 0.97, 0.94), cov(best - 1.1 * s) * 0.92));
    o = over(o, pm(float3(0.925, 0.36, 0.13), cov(best)));
    return saturate(o) * b.y;
}
