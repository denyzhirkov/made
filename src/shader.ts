/** Капля и её субагенты: круги, слитые в одну поверхность, металл или лава по материалу. */
export const MAX_BLOBS = 8;

export const VERTEX = `#version 300 es
in vec2 a;uniform vec4 box;uniform vec2 res;out vec2 p;
void main(){p=box.xy+a*box.zw;vec2 c=p/res*2.-1.;gl_Position=vec4(c.x,-c.y,0,1);}`;

/** Собирает программу и квадрат 0..1 в атрибуте `a`. `null`, если не собралась. */
export function link(gl: WebGL2RenderingContext, vertex: string, fragment: string, names: string[]) {
  const program = gl.createProgram();
  for (const [type, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]] as const) {
    const shader = gl.createShader(type);
    if (!shader) return null;
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(program, shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    console.error("Капли не собрались:", gl.getProgramInfoLog(program));
    return null;
  }
  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), gl.STATIC_DRAW);
  const corner = gl.getAttribLocation(program, "a");
  gl.enableVertexAttribArray(corner);
  gl.vertexAttribPointer(corner, 2, gl.FLOAT, false, 0, 0);
  return Object.fromEntries(names.map((name) => [name, gl.getUniformLocation(program, name)]));
}

export const FRAGMENT = `#version 300 es
precision highp float;
in vec2 p;out vec4 o;
uniform vec3 b[${MAX_BLOBS}];uniform int n;
uniform float t,act,heat,body,seed;uniform vec3 tint;

// Своё число 0..1 для каждого свойства капли.
float own(float k){return fract(sin(seed*12.9898+k*78.233)*43758.5453);}
// Расстояние до поверхности и радиус ближайшей капли.
vec2 map(vec2 q){
  float d=1e5,R=1.;
  for(int i=0;i<${MAX_BLOBS};i++){
    if(i>=n)break;
    float r=b[i].z;float e=length(q-b[i].xy)-r;
    float k=max(2.,min(r,b[0].z)*.85);
    float h=clamp(.5+.5*(d-e)/k,0.,1.);
    if(i==0)h=1.;
    d=mix(d,e,h)-k*h*(1.-h);R=mix(R,r,h);
  }
  float s=1.9/b[0].z;vec2 u=(q-b[0].xy)*s;
  float an=atan(u.y,u.x),ln=min(1.,length(u));
  // Рябь из трёх волн: доли, скорости и сторона вращения у каждой капли свои.
  float turn=own(1.)<.5?-1.:1.;
  d+=R*act*.045*ln*((.6+.7*own(2.))*sin(an*2.+turn*t*(.7+.8*own(3.))+seed)
    +(.4+.6*own(4.))*sin(an*3.-turn*t*(1.+.9*own(5.))+seed*2.)
    +.35*own(6.)*sin(an*4.+turn*t*(.5+.8*own(7.))+seed*3.));
  return vec2(d,R);
}
float box2(vec2 q,vec2 c,vec2 h,float a){
  q-=c;q=mat2(cos(a),-sin(a),sin(a),cos(a))*q;
  vec2 e=abs(q)-h;return length(max(e,0.))+min(max(e.x,e.y),0.);
}
// Студия, которая отражается в металле: горизонт, окно, узкая лампа и подсветка снизу.
float env(vec3 r){
  float y=r.y;float e=mix(.1,.8,smoothstep(-.9,.9,y));
  e*=.3+.7*smoothstep(.0,.34,abs(y+.16));
  vec2 q=r.xy/(r.z+1.35);float v=smoothstep(-.75,-.35,r.z);
  e+=v*1.5*smoothstep(.05,-.03,box2(q,vec2(-.26,.4),vec2(.24,.075),-.35)-.04);
  e+=v*.75*smoothstep(.05,-.03,box2(q,vec2(.5,-.2),vec2(.025,.26),.35)-.02);
  e+=.4*smoothstep(.3,-.1,length(q-vec2(-.1,-.75))-.2);
  return e;
}
void main(){
  vec2 m=map(p);float d=m.x,R=m.y;vec4 c=vec4(0);
  if(heat>.01){float g=exp(-max(d,0.)/(R*.42))*.34*heat;c=vec4(tint*g,g*.55);}
  float a=smoothstep(.6,-.6,d);
  if(a>0.){
    vec2 e=vec2(.7,0);
    vec2 g=vec2(map(p+e.xy).x-map(p-e.xy).x,map(p+e.yx).x-map(p-e.yx).x)/1.4;
    g=g/max(length(g),1e-3);
    float s=clamp(-d/R,0.,1.);float z=sqrt(max(0.,1.-(1.-s)*(1.-s)));
    vec3 N=normalize(vec3(g.x*(1.-s),-g.y*(1.-s),z+.02));
    vec3 r=reflect(vec3(0,0,-1),N);
    // Отражения покачиваются вразнобой.
    float sway=act*.3*sin(t*(.35+.4*own(8.))+seed*5.);r.xy=mat2(cos(sway),sin(sway),-sin(sway),cos(sway))*r.xy;
    float E=env(r),F=pow(1.-N.z,2.2);
    vec3 metal=mix(vec3(1),tint,smoothstep(.5,-.75,r.y)*.9+F*.35)*E*1.12+vec3(max(0.,E-.8))*.8+tint*F*.28*body;
    metal=mix(metal,mix(tint*.8,mix(tint,vec3(1),.34),smoothstep(-.8,.75,-N.y))+metal*.26,.68*body);
    vec3 lava=mix(tint*.5,mix(tint,vec3(1.,.72,.34),smoothstep(.2,-.9,N.y)),smoothstep(-.5,1.,N.z*.9-N.y*.45));
    lava=lava*(.95+.12*sin(t*2.1))+vec3(1.,.9,.8)*max(0.,E-.55)*.75;
    vec3 C=mix(metal,lava,heat);
    float A=mix(.16+.84*F,1.,body);A=clamp(A+E*.35,0.,1.);
    c=mix(c,vec4(C*A,A),a);
  }
  o=c;
}`;
