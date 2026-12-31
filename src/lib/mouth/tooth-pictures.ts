import { DirectionalLight, HemisphereLight, OrthographicCamera, Scene, WebGLRenderer } from "three";
import { disposeToothMaterials, TOOTH_NUMBERS, ToothModel } from "@/lib/mouth/tooth-model";

/** The pictures' size in pixels. */
const WIDTH = 72;
const HEIGHT = 150;
/** Half the width of what a picture shows, in millimetres. */
const HALF_WIDTH = 6.7;

let pictures: ReadonlyMap<number, string> | null = null;

/** A picture (data URL) of each healthy tooth from the front, drawn once. `prepareTeeth` must have finished. */
export function toothPictures(): ReadonlyMap<number, string> {
  pictures ??= drawPictures();
  return pictures;
}

function drawPictures(): ReadonlyMap<number, string> {
  const renderer = new WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: true });
  renderer.setPixelRatio(1);
  renderer.setSize(WIDTH, HEIGHT, false);
  const scene = new Scene();
  const light = new DirectionalLight("#fff", 1.6);
  light.position.set(-3, 4, 6);
  scene.add(new HemisphereLight("#fff", "#c9d6d6", 2.6), light);
  const halfHeight = (HALF_WIDTH * HEIGHT) / WIDTH;
  const camera = new OrthographicCamera(-HALF_WIDTH, HALF_WIDTH, halfHeight, -halfHeight, 0.1, 100);
  camera.position.z = 50;

  const drawn = new Map<number, string>();
  for (const number of TOOTH_NUMBERS) {
    const { mesh, jaw, size } = new ToothModel(number);
    const up = jaw === "upper" ? -1 : 1;
    if (jaw === "upper") mesh.rotation.z = Math.PI;
    mesh.position.y = (up * (size.rootLength - size.height)) / 2;
    scene.add(mesh);
    renderer.render(scene, camera);
    drawn.set(number, renderer.domElement.toDataURL());
    scene.remove(mesh);
    mesh.geometry.dispose();
  }
  disposeToothMaterials();
  renderer.dispose();
  renderer.forceContextLoss();
  return drawn;
}
