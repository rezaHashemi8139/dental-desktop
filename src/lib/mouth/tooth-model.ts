import {
  type BufferGeometry,
  Color,
  Euler,
  Group,
  MathUtils,
  Matrix4,
  Mesh,
  MeshBasicMaterial,
  MeshPhysicalMaterial,
  MeshStandardMaterial,
  Vector3,
} from "three";
import { toothPlace } from "@/lib/mouth/arch";
import { implantGeometry, toothGeometry, toothSurface, type Surface, type ToothGeometry } from "@/lib/mouth/tooth-geometry";
import { nerveGeometry } from "@/lib/mouth/tooth-nerves";
import { JAWS, TOOTH_SIZES, type Jaw, type ToothSize } from "@/lib/mouth/tooth-sizes";
import { isPatientRight, isUpper, QUADRANTS } from "@/lib/teeth";
import { depthInMillimetres, healthyTooth, isGone, toothNumber, toothOfNumber, type ToothState } from "@/lib/tooth-state";

/** Every permanent tooth, by its FDI number. */
export const TOOTH_NUMBERS: readonly number[] = QUADRANTS.flatMap((quadrant) =>
  TOOTH_SIZES.upper.map((_, index) => toothNumber({ quadrant, position: index + 1 })),
);

const enamel = new MeshPhysicalMaterial({
  vertexColors: true,
  roughness: 0.27,
  clearcoat: 0.55,
  clearcoatRoughness: 0.22,
  envMapIntensity: 0.8,
});
const gold = new MeshStandardMaterial({ color: "#e2b95c", metalness: 0.85, roughness: 0.26 });

const SELECTION_TINT = new Color("#8fe3ae");

/** Coloured by the tint itself: light added to white enamel would hardly show. */
function highlighted<T extends MeshStandardMaterial>(material: T): T {
  const copy = material.clone();
  copy.color.multiply(SELECTION_TINT);
  return copy;
}

const MATERIALS = {
  crown: { enamel, gold },
  selectedCrown: { enamel: highlighted(enamel), gold: highlighted(gold) },
  root: new MeshStandardMaterial({ vertexColors: true, roughness: 0.62 }),
  /** Of a tooth with a root canal: its nerves show through. */
  clearRoot: new MeshStandardMaterial({ vertexColors: true, roughness: 0.62, transparent: true, opacity: 0.5, depthWrite: false }),
  nerves: new MeshStandardMaterial({ color: "#b3000c", emissive: "#b3000c", emissiveIntensity: 0.2, roughness: 0.5, envMapIntensity: 0.4 }),
  noRoot: new MeshBasicMaterial({ visible: false }),
  implant: new MeshStandardMaterial({ color: "#a9b8c0", metalness: 0.9, roughness: 0.32 }),
  decay: new MeshStandardMaterial({ vertexColors: true, roughness: 0.85, envMapIntensity: 0.5 }),
  filling: new MeshStandardMaterial({ vertexColors: true, metalness: 0.6, roughness: 0.38 }),
  /** The place of a tooth that is gone, while it is selected. */
  ghost: new MeshStandardMaterial({ color: "#1fb866", transparent: true, opacity: 0.4, depthWrite: false }),
};

/** Frees what a renderer keeps of the teeth; they can be used again. For when that renderer is no longer needed. */
export function disposeTeeth() {
  const { crown, selectedCrown, ...others } = MATERIALS;
  for (const material of [crown, selectedCrown, others].flatMap(Object.values)) material.dispose();
  for (const { geometries, nerves } of parts.values()) {
    nerves?.dispose();
    for (const { normal, mirrored } of geometries.values()) [normal, mirrored].forEach((shape) => shape.dispose());
  }
}

/** A kind of tooth, with its geometry for each combination of findings seen so far, and its nerves once they were seen. */
interface ToothPart {
  size: ToothSize;
  surface: Surface;
  geometries: Map<string, ToothGeometry>;
  nerves?: BufferGeometry;
}

const parts = new Map<string, ToothPart>();
const partKey = (jaw: Jaw, position: number) => `${jaw}${position}`;

function geometryOf({ size, surface, geometries }: ToothPart, caries: boolean, filled: boolean): ToothGeometry {
  const key = `${caries} ${filled}`;
  const known = geometries.get(key);
  if (known) return known;
  const geometry = toothGeometry(surface, size, { caries, filled });
  geometries.set(key, geometry);
  return geometry;
}

/**
 * Makes the shape of every kind of tooth, once while the app runs. The page stays usable meanwhile: it is
 * given its turn after each tooth.
 */
export async function prepareTeeth(): Promise<void> {
  for (const jaw of JAWS) {
    for (const [index, size] of TOOTH_SIZES[jaw].entries()) {
      const key = partKey(jaw, index + 1);
      if (parts.has(key)) continue;
      const part = { size, surface: toothSurface(size, jaw), geometries: new Map() };
      geometryOf(part, false, false);
      parts.set(key, part);
      await new Promise((resolve) => setTimeout(resolve));
    }
  }
}

/** How a tooth stands in the bone: degrees and millimetres. */
interface Pose {
  mesial: number;
  buccal: number;
  depth: number;
}

function poseOf(tooth: ToothState): Pose {
  return { mesial: tooth.mesialTilt, buccal: tooth.buccalTilt, depth: depthInMillimetres(tooth) };
}

/** Differences smaller than this are not worth another step of the movement. */
const POSE_TOLERANCE = 0.01;

/** One tooth of the model. `prepareTeeth` must have finished. */
export class ToothModel {
  readonly jaw: Jaw;
  readonly size: ToothSize;
  /** -1 on the patient's right, 1 on the left. */
  readonly side: number;
  /** Stands in the tooth's place on the arch, with y towards the biting edge and z out of the mouth. */
  readonly root = new Group();
  readonly mesh: Mesh;
  private readonly mirrored: boolean;
  /** Tilted and sunk into the bone. */
  private readonly body = new Group();
  private readonly implant: Mesh;
  private readonly nerves = new Mesh(undefined, MATERIALS.nerves);
  private readonly part: ToothPart;
  private pose: Pose = poseOf(healthyTooth(0));
  private target: Pose = this.pose;

  constructor(readonly number: number) {
    const { quadrant, position } = toothOfNumber(number);
    this.jaw = isUpper(quadrant) ? "upper" : "lower";
    this.side = isPatientRight(quadrant) ? -1 : 1;
    this.size = TOOTH_SIZES[this.jaw][position - 1];
    this.mirrored = (this.jaw === "upper") === this.side > 0;
    this.part = parts.get(partKey(this.jaw, position))!;
    this.mesh = new Mesh();
    this.implant = new Mesh(
      implantGeometry(Math.min(this.size.rootLength, 11.5), Math.min(this.size.width * 0.27, 2.1)),
      MATERIALS.implant,
    );
    this.nerves.scale.x = this.mirror;
    this.body.add(this.mesh, this.implant, this.nerves);
    this.root.add(this.body);
    this.show(healthyTooth(number), false);
    this.stand(position);
  }

  /** 1, or -1 for a mirrored tooth. */
  private get mirror() {
    return this.mirrored ? -1 : 1;
  }

  /** Whether the tooth, or its ghost, can be seen. */
  get visible() {
    return this.body.visible;
  }

  private stand(position: number) {
    const place = toothPlace(this.jaw, position, this.side);
    const up = new Vector3(0, this.jaw === "upper" ? -1 : 1, 0);
    const out = new Vector3(place.outX, 0, place.outZ);
    const along = new Vector3().crossVectors(up, out);
    const tilt = MathUtils.degToRad(place.labialTilt);
    this.root.quaternion.setFromRotationMatrix(new Matrix4().makeBasis(along, up, out));
    this.root.position.set(place.x, up.y * place.neck, place.z);
    this.root.rotateX(tilt);
    this.root.translateZ(-Math.sin(tilt) * this.size.height * 0.5);
  }

  /** Shows what is recorded about the tooth. It moves to its new position with `move`. */
  show(tooth: ToothState, selected: boolean) {
    this.target = poseOf(tooth);
    const gone = isGone(tooth);
    const isImplant = tooth.status === "implant";
    this.body.visible = !gone || selected;
    this.implant.visible = isImplant;
    const showsFindings = tooth.status === "present" && !tooth.crown;
    const { normal, mirrored } = geometryOf(this.part, showsFindings && tooth.caries, showsFindings && tooth.filled);
    this.mesh.geometry = this.mirrored ? mirrored : normal;
    this.nerves.visible = tooth.status === "present" && tooth.rootCanal;
    if (this.nerves.visible) this.nerves.geometry = this.part.nerves ??= nerveGeometry(this.size, this.jaw);
    if (gone) {
      this.mesh.material = MATERIALS.ghost;
      return;
    }
    const crown = selected ? MATERIALS.selectedCrown : MATERIALS.crown;
    const root = tooth.rootCanal ? MATERIALS.clearRoot : MATERIALS.root;
    this.mesh.material = [tooth.crown ? crown.gold : crown.enamel, isImplant ? MATERIALS.noRoot : root, MATERIALS.decay, MATERIALS.filling];
  }

  /** Goes a share (0 to 1) of the way to the recorded position. Returns whether the tooth moved. */
  move(share: number): boolean {
    const next = { ...this.pose };
    for (const key of ["mesial", "buccal", "depth"] as const) {
      const left = this.target[key] - this.pose[key];
      next[key] = Math.abs(left) > POSE_TOLERANCE ? this.pose[key] + left * share : this.target[key];
    }
    if (next.mesial === this.pose.mesial && next.buccal === this.pose.buccal && next.depth === this.pose.depth) return false;
    this.pose = next;
    this.applyPose();
    return true;
  }

  /** Turns the tooth round a point inside its crown, then sinks it. */
  private applyPose() {
    const mesial = MathUtils.degToRad(this.pose.mesial);
    const { quaternion, position } = this.body;
    const pivot = this.size.height * 0.45;
    quaternion.setFromEuler(new Euler(MathUtils.degToRad(this.pose.buccal), 0, this.mirror * mesial, "ZXY"));
    position.set(0, -pivot, 0).applyQuaternion(quaternion);
    // A deep tooth that lies down also slides, so that it stays clear of its neighbour.
    const slide = Math.sin(Math.abs(mesial)) * 3 * Math.min(1, this.pose.depth / 6);
    position.x += this.mirror * slide;
    position.y += pivot - this.pose.depth;
  }

  /** Where the tooth's label goes: over its biting edge, in the space of the whole model. */
  labelPoint(): Vector3 {
    return this.body.localToWorld(new Vector3(0, this.size.height + 2.5, 0));
  }
}
