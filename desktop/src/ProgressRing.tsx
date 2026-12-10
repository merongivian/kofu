/** A download's progress: a ring that fills as pages arrive (`total`
 * known), or a spinner of the same size while it isn't yet (Apple's
 * guidance: determinate when it can be, without changing shape). */
export default function ProgressRing({ done, total, size }: { done: number; total: number; size: number }) {
  const stroke = Math.max(2, Math.round(size / 11));
  const radius = (size - stroke) / 2;
  const circumference = 2 * Math.PI * radius;
  const known = total > 0;
  const fraction = known ? Math.min(1, done / total) : 0.25;
  return (
    <svg
      className={`progress-ring${known ? "" : " spinning"}`}
      width={size}
      height={size}
      viewBox={`0 0 ${size} ${size}`}
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={known ? total : undefined}
      aria-valuenow={known ? done : undefined}
    >
      <circle className="progress-ring-track" cx={size / 2} cy={size / 2} r={radius} strokeWidth={stroke} fill="none" />
      <circle
        className="progress-ring-fill"
        cx={size / 2}
        cy={size / 2}
        r={radius}
        strokeWidth={stroke}
        fill="none"
        strokeLinecap="round"
        strokeDasharray={circumference}
        strokeDashoffset={circumference * (1 - fraction)}
        transform={`rotate(-90 ${size / 2} ${size / 2})`}
      />
    </svg>
  );
}
