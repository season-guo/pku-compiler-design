int main() {
  int arr[7] = {1, 2, 3, 4, 5};
  int i = 0;
  while (i < 7) {
    int x[7] = {};
    arr[i] = arr[i] + i + x[i];
    x[i] = arr[i];
    i = i + 1;
  }
  return arr[6];
}
