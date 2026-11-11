int x;

int t() {
  x = x + 1;
  return 1;
}

int main() {
  t() || t();
  return x;
}