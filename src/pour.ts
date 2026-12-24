import { link } from "./shader.ts";

/** Как в src-tauri/src/window.rs: капсула и просвет под ней. */
export const CAPSULE = { width: 438, height: 52 };
export const GAP = 12;
const RADIUS = 26;

const clamp = (x: number) => Math.min(1, Math.max(0, x));
const lerp = (from: number, to: number, k: number) => from + (to - from) * k;
const smooth = (x: number) => x * x * (3 - 2 * x);

/** Дошла до края, чуть отхлынула и успокоилась. За край не выходит: там кончается окно. */
const settle = (x: number) => (x < 0.6 ? 1 - (1 - x / 0.6) ** 3 : 1 - 0.022 * Math.sin((Math.PI * (x - 0.6)) / 0.4));

/**
 * Форма течения в момент `p` от 0 до 1. Ноль по `y` у дальнего от карточки края капсулы.
 * Капля роняет бусину на струйке, бусина разливается в карточку, струйка рвётся посередине.
 */
export function flow(p: number, x: number, height: number) {
  const part = (from: number, to: number) => clamp((p - from) / (to - from));
  const middle = CAPSULE.height / 2;
  const top = CAPSULE.height + GAP;
  const y = lerp(middle, top + Math.min(height / 2, 44), part(0, 0.36) ** 1.8);
  const r = lerp(4, 15, smooth(part(0, 0.3)));
  const grow = (from: number) => settle(part(from, from + 0.62));
  const box = [
    lerp(Math.max(0, x - r), 0, grow(0.26)),
    lerp(y - r, top, grow(0.26)),
    lerp(x + r, CAPSULE.width, grow(0.3)),
    lerp(Math.min(y + r, top + height), top + height, grow(0.34)),
  ] as const;
  return {
    bead: [x, y] as const,
    box,
    radius: Math.min(lerp(r, RADIUS, part(0.26, 0.6)), (box[2] - box[0]) / 2, (box[3] - box[1]) / 2),
    /** Толщина (в конце меньше нуля, чтобы не осталось волоска) и насколько струйка перетянута посередине. */
    strand: [
      5.5 * smooth(part(0, 0.12)) * (1 - 0.3 * part(0.3, 0.55)) * (1 - smooth(part(0.76, 0.92))) - 1.5 * part(0.7, 0.92),
      0.35 + 2.6 * part(0.5, 0.76) ** 2,
    ] as const,
    merge: 20 * (1 - smooth(part(0.7, 0.95))) + 0.01,
    cool: smooth(part(0.36, 0.94)),
  };
}

const VERTEX = `#version 300 es
in vec2 a;uniform vec2 size;out vec2 p;
void main(){p=a*size;gl_Position=vec4(a.x*2.-1.,1.-a.y*2.,0,1);}`;

const FRAGMENT = `#version 300 es
precision highp float;
in vec2 p;out vec4 o;
uniform vec2 size,bead,strand;uniform vec4 box;
uniform float radius,merge,cool,up;
const vec3 tint=vec3(1.,.36,.1);

// Расстояние до поверхности и насколько здесь ещё струйка, а не карточка.
vec2 map(vec2 q){
  if(up>.5)q.y=size.y-q.y;
  vec2 s=vec2(bead.x,${CAPSULE.height / 2}.);
  float h=clamp((q.y-s.y)/max(bead.y-s.y,1.),0.,1.);
  float line=length(q-vec2(s.x,mix(s.y,bead.y,h)))-max(strand.x,0.)*(1.-strand.y*4.*h*(1.-h))-min(strand.x,0.);
  float root=length(q-s)-min(9.,strand.x*2.);
  float k=clamp(.5+.5*(root-line)/9.,0.,1.);
  line=mix(root,line,k)-9.*k*(1.-k);
  vec2 c=(box.xy+box.zw)*.5,e=abs(q-c)-(box.zw-box.xy)*.5+radius;
  float card=length(max(e,0.))+min(max(e.x,e.y),0.)-radius;
  k=clamp(.5+.5*(card-line)/merge,0.,1.);
  return vec2(mix(card,line,k)-merge*k*(1.-k),k);
}
void main(){
  vec2 m=map(p);float d=m.x;
  vec2 q=up>.5?vec2(p.x,size.y-p.y):p;
  float spread=(box.z-box.x)*.16;
  float heat=max(m.y,exp(-length((q-bead)*vec2(.6,1.))/(20.+spread)))*(1.-cool*(1.-.75*m.y));
  vec4 c=vec4(tint,.5)*exp(-max(d,0.)/5.)*.28*heat*(1.-cool);
  float a=smoothstep(.5,-.5,d);
  if(a>0.){
    vec2 e=vec2(.7,0);
    vec2 g=vec2(map(p+e.xy).x-map(p-e.xy).x,map(p+e.yx).x-map(p-e.yx).x);
    g/=max(length(g),1e-3);
    float s=clamp(-d/mix(16.,6.,m.y),0.,1.),z=sqrt(max(0.,1.-(1.-s)*(1.-s)));
    vec3 N=normalize(vec3(g.x*(1.-s),-g.y*(1.-s),z+.02));
    // Та же лава, что у капли в shader.ts, и тот же тёмный фон, что у карточки в styles.css.
    vec3 lava=mix(tint*.5,mix(tint,vec3(1.,.72,.34),smoothstep(.2,-.9,N.y)),smoothstep(-.5,1.,N.z*.9-N.y*.45));
    lava+=vec3(1.,.9,.8)*.55*pow(max(0.,dot(N,normalize(vec3(-.35,.75,.55)))),14.);
    float card=up>.5?0.:${CAPSULE.height + GAP}.;
    float v=clamp((p.y-card)/(size.y-${CAPSULE.height + GAP}.),0.,1.);
    vec4 dark=mix(vec4(30.,31.,35.,204.),vec4(17.,18.,21.,224.),v)/255.;
    dark.rgb*=dark.a;
    float rim=.2*smoothstep(-1.,-.2,d)+.45*pow(1.-s,3.)*(.35+.65*max(N.y,0.))*(1.-cool);
    dark+=vec4(rim)*(1.-dark);
    c=mix(c,mix(dark,vec4(lava,1.),smoothstep(.06,.8,heat)),a);
  }
  o=c;
}`;

/** Холст течения. Рисует только в движении: в покое его нет на экране вовсе. */
export function createPour(canvas: HTMLCanvasElement) {
  let gl: WebGL2RenderingContext | null = null;
  let at: Record<string, WebGLUniformLocation | null> = {};
  function start() {
    gl = canvas.getContext("webgl2", { premultipliedAlpha: true, alpha: true, antialias: false, powerPreference: "low-power" });
    const uniforms = gl && link(gl, VERTEX, FRAGMENT, ["size", "bead", "strand", "box", "radius", "merge", "cool", "up"]);
    if (uniforms) at = uniforms;
    else gl = null;
  }
  canvas.hidden = true;
  canvas.addEventListener("webglcontextlost", (e) => {
    e.preventDefault();
    gl = null;
  });
  canvas.addEventListener("webglcontextrestored", start);
  start();

  return {
    get ready() {
      return gl !== null;
    },
    hide: () => (canvas.hidden = true),
    draw(p: number, x: number, height: number, up: boolean) {
      if (!gl) return;
      const total = CAPSULE.height + GAP + height;
      const ratio = Math.min(2, devicePixelRatio);
      const [width, rows] = [Math.round(CAPSULE.width * ratio), Math.round(total * ratio)];
      if (canvas.width !== width || canvas.height !== rows) Object.assign(canvas, { width, height: rows });
      Object.assign(canvas.style, { width: `${CAPSULE.width}px`, height: `${total}px`, top: `${up ? -GAP - height : 0}px` });
      canvas.hidden = false;
      const shape = flow(p, x, height);
      gl.viewport(0, 0, width, rows);
      gl.uniform2f(at.size!, CAPSULE.width, total);
      gl.uniform2f(at.bead!, ...shape.bead);
      gl.uniform2f(at.strand!, ...shape.strand);
      gl.uniform4f(at.box!, ...shape.box);
      gl.uniform1f(at.radius!, shape.radius);
      gl.uniform1f(at.merge!, shape.merge);
      gl.uniform1f(at.cool!, shape.cool);
      gl.uniform1f(at.up!, up ? 1 : 0);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    },
  };
}
