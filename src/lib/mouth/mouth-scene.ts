import {
  ACESFilmicToneMapping,
  BufferGeometry,
  DirectionalLight,
  DoubleSide,
  Group,
  MathUtils,
  Mesh,
  MeshPhysicalMaterial,
  PerspectiveCamera,
  PMREMGenerator,
  Raycaster,
  Scene,
  Vector2,
  Vector3,
  WebGLRenderer,
} from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { RoomEnvironment } from "three/examples/jsm/environments/RoomEnvironment.js";
import { gumKey } from "@/lib/mouth/arch";
import { palateGeometry, shapeGum, tongueGeometry } from "@/lib/mouth/soft-tissue";
import { disposeToothMaterials, TOOTH_NUMBERS, ToothModel } from "@/lib/mouth/tooth-model";
import { JAWS, type Jaw, type Mouth } from "@/lib/mouth/tooth-sizes";
import { healthyTooth, isGone } from "@/lib/tooth-state";

/** Ready-made sides to look from. "upper" and "lower" show the biting side of one jaw. */
export const MOUTH_VIEWS = ["front", "right", "left", "upper", "lower"] as const;
export type MouthView = (typeof MOUTH_VIEWS)[number];

/** Where to look from, and at. */
const VIEW_POINTS: Record<MouthView, { camera: Vector3; target: Vector3 }> = {
  front: { camera: new Vector3(0, 12, 222), target: new Vector3(0, -7, 18) },
  right: { camera: new Vector3(-185, 12, 70), target: new Vector3(0, -4, 20) },
  left: { camera: new Vector3(185, 12, 70), target: new Vector3(0, -4, 20) },
  upper: { camera: new Vector3(0, -185, 21), target: new Vector3(0, 0, 20) },
  lower: { camera: new Vector3(0, 190, 21), target: new Vector3(0, 0, 20) },
};

/** How far the mouth opens, in degrees. */
export const DEFAULT_OPENING = 9;
export const MAX_OPENING = 28;

/** From this opacity the gum hides what is behind it, also from clicks. */
const SOLID_GUM = 0.9;
/** A press that moves less than this (in pixels) is a click, not a turn of the model. */
const CLICK_TOLERANCE = 5;
const HOVER_INTERVAL_MS = 45;
const PICTURE_QUALITY = 0.9;

export interface MouthSceneEvents {
  /** The tooth clicked, null beside them. */
  onSelect: (number: number | null) => void;
  /** The tooth under the pointer. */
  onHover: (number: number | null) => void;
  /** After each new frame: the labels over the teeth may have to move. */
  onFrame: () => void;
}

/** A way for the camera to go. `progress` runs from 0 to 1. */
interface Flight {
  progress: number;
  from: { camera: Vector3; target: Vector3 };
  to: { camera: Vector3; target: Vector3 };
}

/**
 * The 3D model of a patient's mouth in `container`, turned and zoomed with the pointer. It draws only when something
 * changed. `prepareTeeth` must have finished. Throws where the computer cannot show 3D. Call `dispose` when done.
 */
export class MouthScene {
  private readonly renderer: WebGLRenderer;
  private readonly scene = new Scene();
  private readonly camera = new PerspectiveCamera(28, 1, 5, 900);
  private readonly controls: OrbitControls;
  private readonly environment;
  private readonly raycaster = new Raycaster();
  private readonly resizeObserver: ResizeObserver;
  private readonly reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  /** Turns the lower jaw to open the mouth. */
  private readonly hinge = new Group();
  private readonly jaws: Record<Jaw, Group> = { upper: new Group(), lower: new Group() };
  private readonly gums: Record<Jaw, Mesh>;
  private readonly gumKeys: Partial<Record<Jaw, string>> = {};
  private readonly gumMaterial = new MeshPhysicalMaterial({
    color: "#e08f90",
    roughness: 0.42,
    clearcoat: 0.5,
    clearcoatRoughness: 0.35,
    envMapIntensity: 0.7,
  });
  private readonly softMaterial = new MeshPhysicalMaterial({
    color: "#d97c80",
    roughness: 0.5,
    clearcoat: 0.35,
    clearcoatRoughness: 0.4,
    side: DoubleSide,
  });
  private readonly palate = new Mesh(palateGeometry(), this.softMaterial);
  private readonly tongue = new Mesh(tongueGeometry(), this.softMaterial);
  private readonly teeth: ReadonlyMap<number, ToothModel>;
  private mouth: Mouth = new Map();
  /** As the user set it; a view may show the mouth closed meanwhile. */
  private userOpening = DEFAULT_OPENING;
  private opening = DEFAULT_OPENING;
  private targetOpening = DEFAULT_OPENING;
  private flight: Flight | null = null;
  private needsFrame = true;
  private lastFrame = performance.now();
  private lastHover = 0;
  private pressedAt: Vector2 | null = null;

  constructor(
    private readonly container: HTMLElement,
    private readonly events: MouthSceneEvents,
  ) {
    this.renderer = new WebGLRenderer({ antialias: true, alpha: true });
    this.renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
    this.renderer.toneMapping = ACESFilmicToneMapping;
    this.renderer.toneMappingExposure = 1.02;
    const canvas = this.renderer.domElement;
    canvas.className = "absolute inset-0 size-full touch-none";
    container.prepend(canvas);

    const generator = new PMREMGenerator(this.renderer);
    const room = new RoomEnvironment();
    this.environment = generator.fromScene(room, 0.04);
    room.dispose();
    generator.dispose();
    this.scene.environment = this.environment.texture;
    this.scene.environmentIntensity = 0.62;
    this.addLights();

    this.controls = new OrbitControls(this.camera, canvas);
    this.controls.enableDamping = true;
    this.controls.dampingFactor = 0.09;
    this.controls.minDistance = 45;
    this.controls.maxDistance = 330;
    this.controls.addEventListener("change", this.requestFrame);
    this.controls.addEventListener("start", () => (this.flight = null));

    this.hinge.position.set(0, 14, -28);
    this.jaws.lower.position.set(0, -14, 28);
    this.hinge.add(this.jaws.lower);
    this.scene.add(this.jaws.upper, this.hinge);
    const addGum = (jaw: Jaw) => {
      const gum = new Mesh(new BufferGeometry(), this.gumMaterial);
      gum.renderOrder = 2;
      this.jaws[jaw].add(gum);
      return gum;
    };
    this.gums = { upper: addGum("upper"), lower: addGum("lower") };
    this.jaws.upper.add(this.palate);
    this.jaws.lower.add(this.tongue);
    this.teeth = new Map(TOOTH_NUMBERS.map((number) => [number, new ToothModel(number)]));
    for (const tooth of this.teeth.values()) this.jaws[tooth.jaw].add(tooth.root);

    canvas.addEventListener("pointerdown", this.press);
    canvas.addEventListener("pointerup", this.release);
    canvas.addEventListener("pointermove", this.hover);
    canvas.addEventListener("pointerleave", () => this.events.onHover(null));
    this.resizeObserver = new ResizeObserver(() => this.resize());
    this.resizeObserver.observe(container);
    this.resize();
    this.show("front", true);
    this.renderer.setAnimationLoop(this.frame);
  }

  private addLights() {
    const main = new DirectionalLight("#fff", 1.7);
    main.position.set(40, 70, 110);
    const fill = new DirectionalLight("#cdf3f2", 0.7);
    fill.position.set(-80, -30, 40);
    this.scene.add(main, fill);
  }

  /** Frees what the browser does not free by itself; the shapes of the teeth stay for the next time. */
  dispose() {
    this.renderer.setAnimationLoop(null);
    this.resizeObserver.disconnect();
    this.controls.dispose();
    this.scene.traverse((object) => {
      if (object instanceof Mesh) object.geometry.dispose();
    });
    disposeToothMaterials();
    this.gumMaterial.dispose();
    this.softMaterial.dispose();
    this.environment.dispose();
    this.renderer.dispose();
    this.renderer.forceContextLoss();
    this.renderer.domElement.remove();
  }

  /** Shows the recorded teeth and which one is selected. `atOnce`: without moving them there. */
  setTeeth(mouth: Mouth, selected: number | null, atOnce = false) {
    this.mouth = mouth;
    for (const [number, tooth] of this.teeth) {
      tooth.show(mouth.get(number) ?? healthyTooth(number), number === selected);
      if (atOnce) tooth.move(1);
    }
    for (const jaw of JAWS) {
      const key = gumKey(jaw, mouth);
      if (this.gumKeys[jaw] === key) continue;
      this.gumKeys[jaw] = key;
      shapeGum(this.gums[jaw].geometry, jaw, mouth);
    }
    this.requestFrame();
  }

  /** From 0 (not there) to 1 (solid). */
  setGumOpacity(opacity: number) {
    this.gums.upper.visible = this.gums.lower.visible = opacity > 0.01;
    for (const [material, share] of [
      [this.gumMaterial, opacity],
      [this.softMaterial, Math.min(1, opacity * 1.1)],
    ] as const) {
      material.transparent = opacity < 1;
      material.opacity = share;
      material.depthWrite = opacity > SOLID_GUM;
      material.needsUpdate = true;
    }
    this.requestFrame();
  }

  /** Shows or hides the palate and the tongue. */
  setSoftTissue(visible: boolean) {
    this.palate.visible = this.tongue.visible = visible;
    this.requestFrame();
  }

  setOpening(degrees: number) {
    this.userOpening = this.targetOpening = degrees;
    this.requestFrame();
  }

  isJawVisible(jaw: Jaw): boolean {
    return this.jaws[jaw].visible;
  }

  private setVisibleJaws(jaws: readonly Jaw[]) {
    for (const jaw of JAWS) this.jaws[jaw].visible = jaws.includes(jaw);
  }

  /** Goes to a ready-made view, `atOnce` or as a movement of the camera. */
  show(view: MouthView, atOnce = false) {
    const oneJaw = view === "upper" || view === "lower";
    this.setVisibleJaws(oneJaw ? [view] : JAWS);
    this.targetOpening = view === "lower" ? 0 : this.userOpening;
    const { camera, target } = VIEW_POINTS[view];
    if (atOnce) {
      this.camera.position.copy(camera);
      this.controls.target.copy(target);
      this.controls.update();
    } else this.flyTo(camera.clone(), target.clone());
    this.requestFrame();
  }

  /** Brings a tooth close, seen from outside the mouth. */
  focus(number: number) {
    const tooth = this.teeth.get(number)!;
    this.setVisibleJaws(JAWS);
    this.targetOpening = this.userOpening;
    // Measured with the mouth as open as it will be.
    this.hinge.rotation.x = MathUtils.degToRad(this.targetOpening);
    this.scene.updateMatrixWorld(true);
    const { x, y, z } = tooth.root.getWorldPosition(new Vector3());
    this.hinge.rotation.x = MathUtils.degToRad(this.opening);

    const isMolar = tooth.size.kind === "molar";
    this.flyTo(
      new Vector3(x + tooth.side * (isMolar ? 88 : 45), y + (tooth.jaw === "upper" ? -6 : 14), z + (isMolar ? 42 : 85)),
      new Vector3(x * 0.9, y, z + (isMolar ? 6 : 0)),
    );
  }

  private flyTo(camera: Vector3, target: Vector3) {
    const from = { camera: this.camera.position.clone(), target: this.controls.target.clone() };
    this.flight = { progress: 0, from, to: { camera, target } };
    this.requestFrame();
  }

  /** Where the label of a tooth goes in the container, in pixels; null when the tooth cannot be seen. */
  labelPosition(number: number): { x: number; y: number } | null {
    const tooth = this.teeth.get(number)!;
    if (!this.jaws[tooth.jaw].visible || !tooth.visible) return null;
    const point = tooth.labelPoint().project(this.camera);
    return {
      x: ((point.x + 1) / 2) * this.container.clientWidth,
      y: ((1 - point.y) / 2) * this.container.clientHeight,
    };
  }

  /** What is on the screen as a JPEG in base64, on the container's own background. */
  picture(): string {
    this.renderer.render(this.scene, this.camera);
    const { domElement: source } = this.renderer;
    const canvas = document.createElement("canvas");
    canvas.width = source.width;
    canvas.height = source.height;
    const context = canvas.getContext("2d")!;
    context.fillStyle = getComputedStyle(this.container).backgroundColor;
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.drawImage(source, 0, 0);
    return canvas.toDataURL("image/jpeg", PICTURE_QUALITY).split(",")[1];
  }

  private requestFrame = () => {
    this.needsFrame = true;
  };

  private resize() {
    const { clientWidth, clientHeight } = this.container;
    if (!clientWidth || !clientHeight) return;
    this.renderer.setSize(clientWidth, clientHeight, false);
    this.camera.aspect = clientWidth / clientHeight;
    this.camera.updateProjectionMatrix();
    this.requestFrame();
  }

  private frame = () => {
    const now = performance.now();
    const seconds = Math.min(0.05, (now - this.lastFrame) / 1000);
    this.lastFrame = now;
    const atOnce = this.reducedMotion.matches;
    const share = atOnce ? 1 : 1 - Math.exp(-seconds * 9);
    for (const tooth of this.teeth.values()) if (tooth.move(share)) this.needsFrame = true;
    this.moveJaw(share);
    this.moveCamera(atOnce ? 1 : seconds * 1.7);
    this.controls.update();
    if (!this.needsFrame) return;
    this.needsFrame = false;
    this.renderer.render(this.scene, this.camera);
    this.events.onFrame();
  };

  private moveJaw(share: number) {
    const left = this.targetOpening - this.opening;
    if (left) {
      this.opening = Math.abs(left) > 0.01 ? this.opening + left * share : this.targetOpening;
      this.needsFrame = true;
    }
    this.hinge.rotation.x = MathUtils.degToRad(this.opening);
  }

  /** Moves along the flight in a curve: the distance to the target changes evenly instead of cutting through the mouth. */
  private moveCamera(step: number) {
    if (!this.flight) return;
    const { from, to } = this.flight;
    this.flight.progress = Math.min(1, this.flight.progress + step);
    const eased = 1 - (1 - this.flight.progress) ** 3;
    const { target } = this.controls;
    target.lerpVectors(from.target, to.target, eased);
    const distance = MathUtils.lerp(from.camera.distanceTo(from.target), to.camera.distanceTo(to.target), eased);
    this.camera.position.lerpVectors(from.camera, to.camera, eased).sub(target).setLength(distance).add(target);
    if (this.flight.progress === 1) this.flight = null;
    this.needsFrame = true;
  }

  private toothAt({ clientX, clientY }: PointerEvent): number | null {
    const { left, top, width, height } = this.renderer.domElement.getBoundingClientRect();
    const point = new Vector2(((clientX - left) / width) * 2 - 1, 1 - ((clientY - top) / height) * 2);
    this.raycaster.setFromCamera(point, this.camera);
    const numbers = new Map<unknown, number>();
    for (const [number, tooth] of this.teeth) {
      if (this.jaws[tooth.jaw].visible && !isGone(this.mouth.get(number))) numbers.set(tooth.mesh, number);
    }
    const gums = this.gumMaterial.opacity > SOLID_GUM ? JAWS.filter((jaw) => this.jaws[jaw].visible) : [];
    const targets = [...numbers.keys(), ...gums.map((jaw) => this.gums[jaw])] as Mesh[];
    const [hit] = this.raycaster.intersectObjects(targets, false);
    return (hit && numbers.get(hit.object)) ?? null;
  }

  private press = ({ clientX, clientY }: PointerEvent) => {
    this.pressedAt = new Vector2(clientX, clientY);
  };

  private release = (event: PointerEvent) => {
    const moved = this.pressedAt?.distanceTo(new Vector2(event.clientX, event.clientY)) ?? Infinity;
    this.pressedAt = null;
    if (moved < CLICK_TOLERANCE) this.events.onSelect(this.toothAt(event));
  };

  private hover = (event: PointerEvent) => {
    if (event.buttons || performance.now() - this.lastHover < HOVER_INTERVAL_MS) return;
    this.lastHover = performance.now();
    const number = this.toothAt(event);
    this.renderer.domElement.style.cursor = number ? "pointer" : "grab";
    this.events.onHover(number);
  };
}
