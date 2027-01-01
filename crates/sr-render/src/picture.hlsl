// The game's picture and the finished frame (d3d.rs).

Texture2D tex0 : register(t0);
SamplerState samp : register(s0);

cbuffer Blit : register(b0)
{
    float4 blit;  // ps_dim: x: strength; ps_resolve: xy: scene pixels per picture pixel
};

struct BlitOut
{
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

BlitOut vs_blit(uint id : SV_VertexID)
{
    BlitOut o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}

float4 ps_blit(BlitOut i) : SV_Target
{
    return float4(saturate(tex0.Sample(samp, i.uv).rgb), 1);
}

// A fade: black over the whole target (premultiplied, blended over it).
float4 ps_dim(BlitOut i) : SV_Target
{
    return float4(0, 0, 0, blit.x);
}

// ---- the game's picture (d3d.rs `draw_picture`) ----

cbuffer Picture : register(b0)
{
    float4 pic_size;  // xy: texture size in texels, zw: target pixels per texel
    float4 pic_unused;
};

// The picture (premultiplied: transparent where the 3D shows) over the viewport. Every texel is a flat block and only
// the last target pixel of each block blends with the next texel, by how much of it the next texel covers (sharp
// bilinear: the texel coordinate is pulled to the texel centre except within half a target pixel of a texel edge, then
// sampled bilinearly).
float4 ps_picture(BlitOut i) : SV_Target
{
    float2 t = i.uv * pic_size.xy;
    float2 scale = max(pic_size.zw, 1.0);
    float2 fl = floor(t);
    float2 d = t - fl - 0.5;
    float2 range = 0.5 - 0.5 / scale;
    t = fl + 0.5 + (d - clamp(d, -range, range)) * scale;
    return tex0.SampleLevel(samp, t / pic_size.xy, 0);
}

// ---- render scale (d3d.rs, module documentation) ----

Texture2D<float> cov0 : register(t1);

// The 3D layer of the scene (t0, where the coverage t1 marks it) over the full-resolution
// picture, premultiplied by its coverage (blend: one, inverse source alpha). blit.xy: scene
// pixels per picture pixel. A larger scene is averaged over each picture pixel's footprint
// with exact area weights (a box filter: every scene pixel counts, nothing aliases from
// skipped samples); a smaller one is interpolated bilinearly.
float4 ps_resolve(BlitOut i) : SV_Target
{
    uint sw, sh;
    tex0.GetDimensions(sw, sh);
    int2 last = int2(sw, sh) - 1;
    float2 k = blit.xy;
    float4 sum = float4(0, 0, 0, 0);
    if (k.x > 1.0 || k.y > 1.0)
    {
        float2 a = (i.pos.xy - 0.5) * k;
        float2 b = (i.pos.xy + 0.5) * k;
        int2 i0 = (int2)floor(a);
        [loop] for (int y = 0; y < 4; y++)
        {
            float wy = min(b.y, i0.y + y + 1.0) - max(a.y, (float)(i0.y + y));
            if (wy <= 0.0)
                continue;
            [loop] for (int x = 0; x < 4; x++)
            {
                float wx = min(b.x, i0.x + x + 1.0) - max(a.x, (float)(i0.x + x));
                if (wx <= 0.0)
                    continue;
                int3 p = int3(min(i0 + int2(x, y), last), 0);
                float c = cov0.Load(p);
                sum += float4(tex0.Load(p).rgb * c, c) * (wx * wy);
            }
        }
        return sum / (k.x * k.y);
    }
    float2 s = i.pos.xy * k - 0.5;
    int2 i0 = (int2)floor(s);
    float2 f = s - i0;
    [unroll] for (int n = 0; n < 4; n++)
    {
        int2 o = int2(n & 1, n >> 1);
        int3 p = int3(clamp(i0 + o, int2(0, 0), last), 0);
        float w = (o.x ? f.x : 1.0 - f.x) * (o.y ? f.y : 1.0 - f.y);
        float c = cov0.Load(p);
        sum += float4(tex0.Load(p).rgb * c, c) * w;
    }
    return sum;
}
