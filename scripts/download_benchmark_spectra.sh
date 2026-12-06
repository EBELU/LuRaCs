#!/usr/bin/env bash
# Download calibrated gamma-ray spectroscopy benchmark datasets from Sandia National
# Laboratories' InterSpec tutorials portal into `tests/data/benchmarks/` (gitignored).
#
# Datasets fetched:
#   1. HPGe Detector Response Function (DRF) calibration suite + source_info.txt
#   2. 3x3 NaI(Tl) DRF calibration suite + source_info.txt
#   3. Real calibrated `.n42` example problem spectra (3x3 NaI, 40% HPGe buried source,
#      40% HPGe uranium enrichment)
#
# Usage:
#   ./scripts/download_benchmark_spectra.sh
#   cargo test -p luracs-io --test peak_detection_benchmark -- --nocapture

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-${REPO_ROOT}/tests/data/benchmarks}"

BASE_URL="https://sandialabs.github.io/InterSpec/tutorials"

mkdir -p "${OUT_DIR}/hpge_drf" "${OUT_DIR}/nai_3x3_drf" "${OUT_DIR}/examples"

download() {
    local url="$1"
    local dest="$2"
    if [[ -f "${dest}" && -s "${dest}" ]]; then
        echo "[skip] $(basename "${dest}") already exists"
        return 0
    fi
    echo "[get]  ${url}"
    curl -fsSL --retry 3 --retry-delay 2 -o "${dest}" "${url}"
}

echo "==> Downloading Sandia InterSpec calibrated benchmark spectra to ${OUT_DIR}"

# 1. HPGe DRF calibration set
download "${BASE_URL}/make_drf/cal_data_HPGe/source_info.txt" \
    "${OUT_DIR}/hpge_drf/source_info.txt"
download "${BASE_URL}/make_drf/cal_data_HPGe/drf_cal_data_HPGe.zip" \
    "${OUT_DIR}/hpge_drf/drf_cal_data_HPGe.zip"
unzip -qo "${OUT_DIR}/hpge_drf/drf_cal_data_HPGe.zip" -d "${OUT_DIR}/hpge_drf"

# 2. 3x3 NaI(Tl) DRF calibration set
download "${BASE_URL}/make_drf/cal_data_NaI_3x3/source_info.txt" \
    "${OUT_DIR}/nai_3x3_drf/source_info.txt"
download "${BASE_URL}/make_drf/cal_data_NaI_3x3/drf_cal_data_3x3_NaI.zip" \
    "${OUT_DIR}/nai_3x3_drf/drf_cal_data_3x3_NaI.zip"
unzip -qo "${OUT_DIR}/nai_3x3_drf/drf_cal_data_3x3_NaI.zip" -d "${OUT_DIR}/nai_3x3_drf"

# 3. Calibrated .n42 example problem spectra
download "${BASE_URL}/example_problems/one_over_r2/problem_1/cargo_container_3x3NaI.n42" \
    "${OUT_DIR}/examples/cargo_container_3x3NaI.n42"
download "${BASE_URL}/example_problems/determine_activity_shielding/problem_1/buried_source_40%25_HPGe.n42" \
    "${OUT_DIR}/examples/buried_source_40pct_HPGe.n42"
download "${BASE_URL}/example_problems/uranium_enrichment/problem_1/uranium_40%25_HPGe_15cm.n42" \
    "${OUT_DIR}/examples/uranium_40pct_HPGe_15cm.n42"

# 4. InterSpec feature-showcase spectra archive (Detective-X in-situ, Pu/U, Cs-134/137)
mkdir -p "${OUT_DIR}/interspec_showcase"
download "https://github.com/sandialabs/InterSpec/releases/download/20240911/spectra.zip" \
    "${OUT_DIR}/interspec_spectra.zip"
unzip -qo "${OUT_DIR}/interspec_spectra.zip" -d "${OUT_DIR}/interspec_showcase"

echo "==> Done! Downloaded files:"
find "${OUT_DIR}" -maxdepth 3 -type f ! -name '*.zip' | sort
