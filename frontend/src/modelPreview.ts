import {
  AmbientLight, AnimationMixer, Bone, Box3, DirectionalLight, Group, Material, Mesh, MeshStandardMaterial,
  PCFShadowMap, PerspectiveCamera, PlaneGeometry, PMREMGenerator, Scene, ShadowMaterial,
  CanvasTexture, type Intersection, Matrix3, Raycaster, SkeletonHelper, Sphere, Texture, Vector2, Vector3, WebGLRenderer,
} from "three";
import type { GLTF } from "three/addons/loaders/GLTFLoader.js";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { RoomEnvironment } from "three/addons/environments/RoomEnvironment.js";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { MeshoptDecoder } from "three/addons/libs/meshopt_decoder.module.js";

const initialPosition = new Vector3(1.6, 0.9, 2.8).setLength(3.7);
const up = new Vector3(0, 1, 0);

export function createModelComparison(host: HTMLElement) {
  const renderer = new WebGLRenderer({ alpha: true, antialias: true });
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = PCFShadowMap;
  renderer.autoClear = false;
  renderer.domElement.setAttribute("aria-hidden", "true");
  renderer.domElement.className = "model-gallery-canvas";
  host.append(renderer.domElement);
  const views = new Set<ModelView>();
  const position = initialPosition.clone();
  const target = new Vector3();
  let environment: ReturnType<PMREMGenerator["fromScene"]> | undefined;
  let textured = true;
  let updating = false;
  let frame = 0;
  let disposed = false;
  let drawingWidth = 0;
  let drawingHeight = 0;
  let drawingRatio = 0;
  let lastFrame: number | undefined;

  function render() {
    if (frame || disposed) return;
    frame = requestAnimationFrame((time) => {
      frame = 0;
      const delta = lastFrame === undefined ? 0 : Math.min((time - lastFrame) / 1000, 0.1);
      lastFrame = time;
      const { clientWidth: width, clientHeight: height } = host;
      if (!width || !height) return;
      const ratio = Math.min(window.devicePixelRatio || 1, 1.5, renderer.capabilities.maxTextureSize / Math.max(width, height));
      if (width !== drawingWidth || height !== drawingHeight || ratio !== drawingRatio) {
        renderer.setDrawingBufferSize(width, height, ratio);
        drawingWidth = width;
        drawingHeight = height;
        drawingRatio = ratio;
      }
      renderer.setScissorTest(false);
      renderer.clear();
      renderer.setScissorTest(true);
      const gallery = host.getBoundingClientRect();
      let playing = false;
      for (const view of views) {
        if (!view.loaded) continue;
        const bounds = view.host.getBoundingClientRect();
        if (!bounds.width || !bounds.height) continue;
        const left = bounds.left - gallery.left;
        const bottom = height - (bounds.bottom - gallery.top);
        view.camera.aspect = bounds.width / bounds.height;
        view.camera.updateProjectionMatrix();
        renderer.setViewport(left, bottom, bounds.width, bounds.height);
        renderer.setScissor(left, bottom, bounds.width, bounds.height);
        playing = view.advance(delta) || playing;
        renderer.render(view.scene, view.camera);
      }
      if (playing) render();
      else lastFrame = undefined;
    });
  }
  const observer = new ResizeObserver(render);
  observer.observe(host);

  function applyCamera(source?: ModelView) {
    updating = true;
    for (const view of views) {
      if (view === source) continue;
      view.camera.position.copy(position);
      view.controls.target.copy(target);
      view.controls.update();
    }
    updating = false;
    render();
  }

  function getEnvironment() {
    if (!environment) {
      const room = new RoomEnvironment();
      const pmrem = new PMREMGenerator(renderer);
      environment = pmrem.fromScene(room, 0.04);
      room.dispose();
      pmrem.dispose();
    }
    return environment.texture;
  }

  return {
    add(host: HTMLElement, url: string, onLoad: (hasTextures: boolean, inspection: ModelInspection) => void,
      onError: () => void, inspect = false) {
      const view = createModelView(host, url, (available, inspection) => {
        view.setTextured(textured);
        onLoad(available, inspection);
        render();
      }, onError, getEnvironment, inspect);
      views.add(view);
      observer.observe(host);
      applyCamera();
      view.controls.addEventListener("change", () => {
        if (updating) return;
        position.copy(view.camera.position);
        target.copy(view.controls.target);
        applyCamera(view);
      });
      return () => {
        if (!views.delete(view)) return;
        observer.unobserve(host);
        view.dispose();
        render();
      };
    },
    pick(clientX: number, clientY: number, atlasRadius = 96) {
      for (const view of views) {
        const found = view.pick(clientX, clientY, atlasRadius);
        if (found) return found;
      }
    },
    highlight(pick: TexturePick | undefined, atlasRadius: number) {
      for (const view of views) view.highlight(pick, atlasRadius);
      render();
    },
    setBaseColor(imageIndex: number, image: CanvasImageSource | undefined) {
      for (const view of views) view.setBaseColor(imageIndex, image);
      render();
    },
    baseColors() {
      for (const view of views) return view.baseColors();
      return [];
    },
    setSkeleton(visible: boolean) {
      for (const view of views) view.setSkeleton(visible);
      render();
    },
    setPlaying(playing: boolean) {
      for (const view of views) view.setPlaying(playing);
      render();
    },
    setAnimationTime(seconds: number) {
      for (const view of views) view.setAnimationTime(seconds);
      render();
    },
    testJoint(index: number, degrees: number) {
      for (const view of views) view.testJoint(index, degrees);
      render();
    },
    setTextured(enabled: boolean) {
      textured = enabled;
      for (const view of views) view.setTextured(enabled);
      render();
    },
    rotateQuarterTurn() {
      position.sub(target).applyAxisAngle(up, Math.PI / 2).add(target);
      applyCamera();
    },
    resetCamera() {
      position.copy(initialPosition);
      target.set(0, 0, 0);
      applyCamera();
    },
    dispose() {
      disposed = true;
      cancelAnimationFrame(frame);
      observer.disconnect();
      for (const view of views) view.dispose();
      views.clear();
      environment?.dispose();
      renderer.dispose();
      renderer.forceContextLoss();
      renderer.domElement.remove();
    },
  };
}

type ModelView = ReturnType<typeof createModelView>;

export type ModelInspection = { joints: string[]; duration: number };
export type TexturePick = {
  imageIndex: number; u: number; v: number; image: CanvasImageSource;
  /** On-screen radius in pixels of the requested atlas radius at the picked point. */
  screenRadius: number;
  /** Hit mesh, hit point in its local space and local units per atlas pixel (for 3D selection). */
  mesh: Mesh; local: Vector3; texel: number;
};

function createModelView(
  host: HTMLElement, url: string, onLoad: (hasTextures: boolean, inspection: ModelInspection) => void, onError: () => void,
  getEnvironment: () => Texture, inspect: boolean,
) {
  const scene = new Scene();
  const camera = new PerspectiveCamera(35, 1, 0.02, 60);
  const controls = new OrbitControls(camera, host);
  controls.minDistance = 0.2;
  controls.maxDistance = 35;
  controls.listenToKeyEvents(host);

  const key = new DirectionalLight(0xffffff, 3.2);
  key.position.set(-3, 5, 2);
  key.castShadow = true;
  key.shadow.mapSize.set(1024, 1024);
  Object.assign(key.shadow.camera, { left: -2, right: 2, top: 2, bottom: -2, near: 0.5, far: 12 });
  key.shadow.camera.updateProjectionMatrix();
  key.shadow.normalBias = 0.008;
  key.shadow.bias = -0.00015;
  const fill = new AmbientLight(0xffffff, 0.65);
  const floor = new Mesh(new PlaneGeometry(30, 30), new ShadowMaterial({ opacity: 0.5 }));
  floor.rotation.x = -Math.PI / 2;
  floor.receiveShadow = true;
  const asset = new Group();
  scene.add(asset, floor, key, fill);
  const gray = new MeshStandardMaterial({ color: 0x929292, roughness: 0.76 });

  const meshes = new Map<Mesh, Material | Material[]>();
  const materials = new Set<Material>();
  const textures = new Set<Texture>();
  const abort = new AbortController();
  let loaded = false;
  let hasTextures = false;
  let parser: GLTF["parser"] | undefined;
  const raycaster = new Raycaster();
  const baseMaps: { material: MeshStandardMaterial; map: Texture; imageIndex: number; meshes: Mesh[]; canvas?: HTMLCanvasElement; overlay?: CanvasTexture;
    shown?: CanvasImageSource; mark?: { pick: TexturePick; radius: number } }[] = [];
  let skeleton: SkeletonHelper | undefined;
  let mixer: AnimationMixer | undefined;
  let playing = false;
  const joints: Bone[] = [];
  let test: { bone: Bone; rest: ReturnType<Bone["quaternion"]["clone"]> } | undefined;

  const setTextured = (enabled: boolean) => {
    if (!loaded) return;
    const textured = hasTextures && enabled;
    for (const [mesh, material] of meshes) mesh.material = textured ? material : gray;
    scene.environment = textured ? getEnvironment() : null;
    key.visible = fill.visible = floor.visible = !textured;
  };

  async function load() {
    const response = await fetch(url, { signal: abort.signal });
    if (!response.ok) throw new Error(`Model download failed (${response.status})`);
    const loader = new GLTFLoader().setMeshoptDecoder(MeshoptDecoder);
    const gltf = await loader.parseAsync(await response.arrayBuffer(), new URL(".", response.url).href);
    const geometries = new Set<Mesh["geometry"]>();
    for (const modelScene of gltf.scenes) {
      modelScene.traverse((object) => {
        if (!(object instanceof Mesh)) return;
        geometries.add(object.geometry);
        for (const material of Array.isArray(object.material) ? object.material : [object.material]) {
          materials.add(material);
          for (const value of Object.values(material)) {
            if (value instanceof Texture) textures.add(value);
          }
        }
      });
    }
    const disposeAsset = () => {
      for (const geometry of geometries) geometry.dispose();
      for (const material of materials) material.dispose();
      for (const texture of textures) texture.dispose();
    };
    if (abort.signal.aborted) {
      disposeAsset();
      return;
    }
    abort.signal.addEventListener("abort", disposeAsset, { once: true });
    parser = gltf.parser;

    gltf.scene.traverse((object) => {
      if (!(object instanceof Mesh)) return;
      meshes.set(object, object.material);
      object.castShadow = object.receiveShadow = true;
    });
    for (const [mesh, original] of meshes) {
      for (const material of (Array.isArray(original) ? original : [original]) as MeshStandardMaterial[]) {
        const index = material.map ? parser.associations.get(material.map)?.textures : undefined;
        const source = index === undefined ? undefined : parser.json.textures?.[index]?.source;
        if (!material.map || source === undefined) continue;
        const existing = baseMaps.find((base) => base.material === material);
        if (existing) existing.meshes.push(mesh);
        else baseMaps.push({ material, map: material.map, imageIndex: source, meshes: [mesh] });
      }
    }
    const bounds = new Box3().setFromObject(gltf.scene);
    const { center, radius } = bounds.getBoundingSphere(new Sphere());
    if (bounds.isEmpty() || !Number.isFinite(radius) || radius <= 0) throw new Error("The model is empty");
    asset.add(gltf.scene);
    asset.position.copy(center).multiplyScalar(-1 / radius);
    asset.scale.setScalar(1 / radius);
    floor.position.y = (bounds.min.y - center.y) / radius - 0.02;
    const clip = inspect ? gltf.animations[0] : undefined;
    if (inspect) {
      gltf.scene.traverse((object) => { if (object instanceof Bone) joints.push(object); });
      if (joints.length) {
        skeleton = new SkeletonHelper(gltf.scene);
        skeleton.visible = false;
        const materials = Array.isArray(skeleton.material) ? skeleton.material : [skeleton.material];
        for (const material of materials) material.depthTest = false;
        skeleton.renderOrder = 10;
        scene.add(skeleton);
      }
      if (clip) {
        mixer = new AnimationMixer(gltf.scene);
        mixer.clipAction(clip).play();
        mixer.update(0);
      }
    }
    hasTextures = [...meshes].some(([, meshMaterials]) =>
      (Array.isArray(meshMaterials) ? meshMaterials : [meshMaterials])
        .some((material) => Object.values(material).some((value) => value instanceof Texture)));
    loaded = true;
    onLoad(hasTextures, { joints: joints.map((bone, index) => bone.name || `Joint ${index + 1}`), duration: clip?.duration ?? 0 });
  }
  void load().catch(() => { if (!abort.signal.aborted) onError(); });

  /** Shows the base color (an alternative version and/or the selection marker) on a material. */
  function paint(base: (typeof baseMaps)[number]) {
    const source = base.shown ?? (base.mark ? (base.map.image as CanvasImageSource) : undefined);
    if (!source) {
      if (base.overlay) { base.overlay.dispose(); base.overlay = undefined; base.material.map = base.map; base.material.needsUpdate = true; }
      return;
    }
    const { width, height } = source as unknown as { width: number; height: number };
    const canvas = base.canvas ??= document.createElement("canvas");
    if (canvas.width !== width || canvas.height !== height) { canvas.width = width; canvas.height = height; }
    const context = canvas.getContext("2d")!;
    context.clearRect(0, 0, width, height);
    context.drawImage(source, 0, 0, width, height);
    if (base.mark) {
      const { pick, radius } = base.mark;
      const geometry = pick.mesh.geometry;
      const position = geometry.getAttribute("position"), uv = geometry.getAttribute("uv");
      const index = geometry.getIndex();
      const count = index ? index.count : position.count;
      const limit = pick.texel * radius;
      const vertex = (i: number) => (index ? index.getX(i) : i);
      const near = new Vector3();
      context.fillStyle = "rgba(0, 220, 80, 0.5)";
      context.beginPath();
      for (let i = 0; i + 2 < count; i += 3) {
        const ids = [vertex(i), vertex(i + 1), vertex(i + 2)];
        if (!ids.some((id) => near.fromBufferAttribute(position, id).distanceTo(pick.local) <= limit)) continue;
        ids.forEach((id, corner) => {
          const x = uv.getX(id) * width, y = uv.getY(id) * height;
          if (corner === 0) context.moveTo(x, y); else context.lineTo(x, y);
        });
        context.closePath();
      }
      context.fill();
    }
    if (!base.overlay || base.overlay.image !== canvas) {
      base.overlay?.dispose();
      const overlay = new CanvasTexture(canvas);
      overlay.flipY = base.map.flipY;
      overlay.colorSpace = base.map.colorSpace;
      overlay.wrapS = base.map.wrapS;
      overlay.wrapT = base.map.wrapT;
      overlay.channel = base.map.channel;
      base.overlay = overlay;
      base.material.map = overlay;
      base.material.needsUpdate = true;
    }
    base.overlay.needsUpdate = true;
  }

  return {
    host, scene, camera, controls,
    get loaded() { return loaded; },
    setTextured,
    setSkeleton(visible: boolean) { if (skeleton) skeleton.visible = visible; },
    setPlaying(value: boolean) { playing = value; },
    setAnimationTime(seconds: number) { mixer?.setTime(seconds); },
    advance(delta: number) {
      if (!playing || !mixer) return false;
      mixer.update(delta);
      return true;
    },
    testJoint(index: number, degrees: number) {
      if (test) test.bone.quaternion.copy(test.rest);
      const bone = joints[index];
      test = bone ? { bone, rest: bone.quaternion.clone() } : undefined;
      bone?.rotateZ(degrees * Math.PI / 180);
    },
    pick(clientX: number, clientY: number, atlasRadius: number): TexturePick | undefined {
      if (!parser) return;
      const bounds = host.getBoundingClientRect();
      raycaster.setFromCamera(new Vector2(
        ((clientX - bounds.left) / bounds.width) * 2 - 1,
        -((clientY - bounds.top) / bounds.height) * 2 + 1,
      ), camera);
      const hit = raycaster.intersectObjects([...meshes.keys()], false)[0];
      if (!hit?.uv) return;
      const original = meshes.get(hit.object as Mesh);
      const list = Array.isArray(original) ? original : original ? [original] : [];
      const material = list[Array.isArray(original) ? hit.face?.materialIndex ?? 0 : 0] as MeshStandardMaterial | undefined;
      const map = material?.map;
      const index = map ? parser.associations.get(map)?.textures : undefined;
      const source = index === undefined ? undefined : parser.json.textures?.[index]?.source;
      const image = map?.image as CanvasImageSource | undefined;
      if (source === undefined || !image) return;
      const size = texelSize(hit, image);
      const perPixel = 2 * Math.tan((camera.fov * Math.PI) / 360) * hit.distance / bounds.height;
      return {
        imageIndex: source, u: hit.uv.x, v: hit.uv.y, image,
        screenRadius: Math.min(Math.max(size ? atlasRadius * size.world / perPixel : 24, 6), 400),
        mesh: hit.object as Mesh, local: (hit.object as Mesh).worldToLocal(hit.point.clone()), texel: size?.local ?? 0,
      };
    },
    highlight(pick: TexturePick | undefined, atlasRadius: number) {
      for (const base of baseMaps) {
        const active = pick && pick.texel > 0 && base.imageIndex === pick.imageIndex && base.meshes.includes(pick.mesh);
        base.mark = active ? { pick, radius: atlasRadius } : undefined;
        paint(base);
      }
    },
    setBaseColor(imageIndex: number, image: CanvasImageSource | undefined) {
      for (const base of baseMaps) {
        if (base.imageIndex !== imageIndex) continue;
        base.shown = image;
        paint(base);
      }
    },
    baseColors() {
      return baseMaps.map((base) => ({ imageIndex: base.imageIndex, image: base.map.image as CanvasImageSource }));
    },
    dispose() {
      abort.abort();
      mixer?.stopAllAction();
      skeleton?.dispose();
      controls.dispose();
      key.shadow.dispose();
      gray.dispose();
      floor.geometry.dispose();
      floor.material.dispose();
    },
  };
}

/** Size of one atlas pixel on the surface at a hit, in mesh-local and world units. */
function texelSize(hit: Intersection, image: CanvasImageSource) {
  const mesh = hit.object as Mesh;
  const face = hit.face;
  const position = mesh.geometry.getAttribute("position");
  const uv = mesh.geometry.getAttribute("uv");
  if (!face || !uv) return;
  const { width, height } = image as unknown as { width: number; height: number };
  const point = (index: number) => new Vector3().fromBufferAttribute(position, index);
  const [a, b, c] = [face.a, face.b, face.c].map(point);
  const du1 = uv.getX(face.b) - uv.getX(face.a), dv1 = uv.getY(face.b) - uv.getY(face.a);
  const du2 = uv.getX(face.c) - uv.getX(face.a), dv2 = uv.getY(face.c) - uv.getY(face.a);
  const determinant = du1 * dv2 - du2 * dv1;
  if (!Number.isFinite(determinant) || Math.abs(determinant) < 1e-12) return;
  const e1 = b.clone().sub(a), e2 = c.clone().sub(a);
  const tangent = e1.clone().multiplyScalar(dv2).sub(e2.clone().multiplyScalar(dv1)).divideScalar(determinant);
  const bitangent = e2.clone().multiplyScalar(du1).sub(e1.clone().multiplyScalar(du2)).divideScalar(determinant);
  const local = (tangent.length() / width + bitangent.length() / height) / 2;
  const linear = new Matrix3().setFromMatrix4(mesh.matrixWorld);
  const world = (tangent.applyMatrix3(linear).length() / width + bitangent.applyMatrix3(linear).length() / height) / 2;
  return { local, world };
}
