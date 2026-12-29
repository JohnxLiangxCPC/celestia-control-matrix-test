export const brand = "Celestia";
export function title(page?: string) {
  return page ? page + " | " + brand : brand;
}
