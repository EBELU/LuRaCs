import type uPlot from 'uplot';

/**
 * uPlot `Series.PathBuilder` implementing centered step (`StepMid`) interpolation.
 *
 * Each channel `i` forms a horizontal plateau centered on `x[i]`, transitioning
 * vertically at the midpoint `0.5 * (x[i] + x[i + 1])`. This matches `rsplot`'s
 * `CurveInterpolation::StepMid` and aligns histogram bins with peak fits and
 * nuclide emission markers.
 */
export const stepMidPath: uPlot.Series.PathBuilder = (
  u: uPlot,
  seriesIdx: number,
  idx0: number,
  idx1: number,
): uPlot.Series.Paths | null => {
  const dataX = u.data[0];
  const dataY = u.data[seriesIdx];
  const series = u.series[seriesIdx];
  if (!dataX || !dataY || !series) return null;

  const xScale = u.series[0]?.scale ?? 'x';
  const yScale = series.scale ?? 'y';

  const stroke = new Path2D();
  let started = false;
  let firstX = 0;
  let prevX = 0;
  let prevY = 0;

  for (let i = idx0; i <= idx1; i++) {
    const xVal = dataX[i];
    const yVal = dataY[i];
    if (xVal == null || yVal == null) continue;

    const px = u.valToPos(xVal, xScale, true);
    const py = u.valToPos(yVal, yScale, true);
    if (!Number.isFinite(px) || !Number.isFinite(py)) continue;

    if (!started) {
      firstX = px;
      stroke.moveTo(px, py);
      started = true;
    } else {
      const midX = (prevX + px) * 0.5;
      stroke.lineTo(midX, prevY);
      stroke.lineTo(midX, py);
      stroke.lineTo(px, py);
    }

    prevX = px;
    prevY = py;
  }

  if (!started) return null;

  let fill: Path2D | null = null;
  if (series.fill != null) {
    fill = new Path2D(stroke);
    const baselineY = u.bbox.top + u.bbox.height;
    fill.lineTo(prevX, baselineY);
    fill.lineTo(firstX, baselineY);
    fill.closePath();
  }

  return {
    stroke,
    fill,
    clip: null,
    band: null,
    flags: 0,
  };
};
