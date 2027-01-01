import {
  DoubleSide,
  Euler,
  Group,
  MathUtils,
  Matrix4,
  Mesh,
  MeshBasicMaterial,
  MeshPhysicalMaterial,
  MeshStandardMaterial,
  Raycaster,
  SphereGeometry,
  Vector3,
} from "three";
import { toothPlace } from "@/lib/mouth/arch";
import { implantGeometry, toothGeometry, type ToothGeometry } from "@/lib/mouth/tooth-geometry";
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

function highlighted<T extends MeshStandardMaterial>(material: T): T {
  const copy = material.clone();
  copy.emissive.set("#0fa3a8");
  copy.emissiveIntensity = 0.42;
  return copy;
}

const MATERIALS = {
  crown: { enamel, gold },
  selectedCrown: { enamel: highlighted(enamel), gold: highlighted(gold) },
  root: new MeshStandardMaterial({ vertexColors: true, roughness: 0.62 }),
  rootCanal: new MeshStandardMaterial({ color: "#e2785f", roughness: 0.55 }),
  noRoot: new MeshBasicMaterial({ visible: false }),
  implant: new MeshStandardMaterial({ color: "#a9b8c0", metalness: 0.9, roughness: 0.32 }),
  decay: new MeshStandardMaterial({ vertexColors: true, roughness: 0.85, envMapIntensity: 0.5 }),
  filled: new MeshStandardMaterial({ color: "#7f97a3", metalness: 0.6, roughness: 0.4 }),
  /** The place of a tooth that is gone, while it is selected. */
  ghost: new MeshStandardMaterial({ color: "#0e8c93", transparent: true, opacity: 0.22, depthWrite: false }),
};

/** Frees what a renderer keeps of the teeth; they can be used again. For when that renderer is no longer needed. */
export function disposeTeeth() {
  const { crown, selectedCrown, ...others } = MATERIALS;
  for (const material of [crown, selectedCrown, others].flatMap(Object.values)) material.dispose();
  for (const { geometry } of parts.values()) {
    for (const { normal, mirrored } of Object.values(geometry)) [normal, mirrored].forEach((shape) => shape.dispose());
  }
}

/** Where a filling shows on a kind of tooth. */
interface Spot {
  point: Vector3;
  /** On the biting surface, as for back teeth, rather than on the front. */
  onTop: boolean;
  radius: number;
}

interface ToothPart {
  geometry: ReturnType<typeof toothGeometry>;
  spot: Spot;
}

const parts = new Map<string, ToothPart>();
const partKey = (jaw: Jaw, position: number) => `${jaw}${position}`;

function findSpot(geometry: ToothGeometry, size: ToothSize, position: number): Spot {
  const onTop = position > 3;
  const ray = new Raycaster();
  if (onTop) ray.set(new Vector3(0, 30, -0.3), new Vector3(0, -1, 0));
  else ray.set(new Vector3(size.width * 0.12, size.height * 0.5, 30), new Vector3(0, 0, -1));
  const surface = new MeshBasicMaterial({ side: DoubleSide });
  const [hit] = ray.intersectObject(new Mesh(geometry.normal, [surface, surface]));
  return { point: hit.point, onTop, radius: size.width * (onTop ? 0.2 : 0.17) };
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
      const geometry = toothGeometry(size, jaw);
      parts.set(key, { geometry, spot: findSpot(geometry.healthy, size, index + 1) });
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
  private readonly geometry: ToothPart["geometry"];
  private readonly filling: Mesh;
  private pose: Pose = poseOf(healthyTooth(0));
  private target: Pose = this.pose;

  constructor(readonly number: number) {
    const { quadrant, position } = toothOfNumber(number);
    this.jaw = isUpper(quadrant) ? "upper" : "lower";
    this.side = isPatientRight(quadrant) ? -1 : 1;
    this.size = TOOTH_SIZES[this.jaw][position - 1];
    this.mirrored = (this.jaw === "upper") === this.side > 0;
    const { geometry, spot } = parts.get(partKey(this.jaw, position))!;
    this.geometry = geometry;
    this.mesh = new Mesh();
    this.implant = new Mesh(
      implantGeometry(Math.min(this.size.rootLength, 11.5), Math.min(this.size.width * 0.27, 2.1)),
      MATERIALS.implant,
    );
    this.filling = this.fillingMesh(spot);
    this.body.add(this.mesh, this.implant, this.filling);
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

  private fillingMesh({ point, onTop, radius }: Spot): Mesh {
    const mesh = new Mesh(new SphereGeometry(1, 20, 14), MATERIALS.filled);
    mesh.position.set(this.mirror * (point.x + (onTop ? 1.035 : 0.81)), point.y + (onTop ? 0.12 : 0), point.z);
    if (onTop) mesh.scale.set(radius * 0.85, 0.62, radius);
    else mesh.scale.set(radius, radius * 1.15, 0.5);
    return mesh;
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
    this.filling.visible = showsFindings && tooth.filled;
    this.mesh.geometry = this.geometry[showsFindings && tooth.caries ? "decayed" : "healthy"][this.mirrored ? "mirrored" : "normal"];
    if (gone) {
      this.mesh.material = MATERIALS.ghost;
      return;
    }
    const crown = selected ? MATERIALS.selectedCrown : MATERIALS.crown;
    const root = tooth.rootCanal ? MATERIALS.rootCanal : MATERIALS.root;
    this.mesh.material = [tooth.crown ? crown.gold : crown.enamel, isImplant ? MATERIALS.noRoot : root, MATERIALS.decay];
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
