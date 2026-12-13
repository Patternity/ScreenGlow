Texture2D desktop : register(t0);
SamplerState linearClamp : register(s0);

struct VertexOut {
    float4 position : SV_Position;
    float2 uv : TEXCOORD;
};

VertexOut Vertex(uint id : SV_VertexID) {
    VertexOut output;
    output.uv = float2((id << 1) & 2, id & 2);
    output.position = float4(output.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return output;
}

float4 Identity(VertexOut v) : SV_Target { return desktop.Sample(linearClamp, v.uv); }
float4 Rotate90(VertexOut v) : SV_Target { return desktop.Sample(linearClamp, float2(v.uv.y, 1 - v.uv.x)); }
float4 Rotate180(VertexOut v) : SV_Target { return desktop.Sample(linearClamp, 1 - v.uv); }
float4 Rotate270(VertexOut v) : SV_Target { return desktop.Sample(linearClamp, float2(1 - v.uv.y, v.uv.x)); }
